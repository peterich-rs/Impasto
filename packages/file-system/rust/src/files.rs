use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use impasto::{Bytes, CanonicalPathRegistry, ImpastoError as _, canonicalize_target};
use tempfile::NamedTempFile;

use crate::{DirEntry, FileError, FileKind, FileStat};

pub const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;

/// Access mode for cross-context canonical-path file leases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathAccess {
    Shared,
    Exclusive,
}

#[derive(Default)]
struct LeaseCount {
    exclusive: bool,
    readers: usize,
    subtree_readers: usize,
}

impl LeaseCount {
    fn is_empty(&self) -> bool {
        !self.exclusive && self.readers == 0 && self.subtree_readers == 0
    }
}

struct LeaseRequest {
    key: PathBuf,
    access: PathAccess,
    subtree: bool,
}

static FILE_LEASES: CanonicalPathRegistry<LeaseCount> = CanonicalPathRegistry::new();

fn lease_table() -> &'static CanonicalPathRegistry<LeaseCount> {
    &FILE_LEASES
}

/// RAII lease coordinating shared readers and exclusive writers/deleters across plugins and windows.
#[must_use = "dropping FilePathLease immediately releases the reserved canonical paths"]
pub struct FilePathLease {
    entries: Vec<(PathBuf, PathAccess)>,
    subtrees: Vec<bool>,
}

impl FilePathLease {
    /// Returns the canonical keys owned by this lease.
    pub fn entries(&self) -> &[(PathBuf, PathAccess)] {
        &self.entries
    }
}

impl Drop for FilePathLease {
    fn drop(&mut self) {
        let mut table = lease_table()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for ((key, access), is_subtree) in self.entries.iter().zip(self.subtrees.iter().copied()) {
            let empty = if let Some(slot) = table.get_mut(key) {
                match (access, is_subtree) {
                    (PathAccess::Shared, false) => slot.readers = slot.readers.saturating_sub(1),
                    (PathAccess::Shared, true) => {
                        slot.subtree_readers = slot.subtree_readers.saturating_sub(1);
                    }
                    (PathAccess::Exclusive, _) => slot.exclusive = false,
                }
                slot.is_empty()
            } else {
                false
            };
            if empty {
                table.remove(key);
            }
        }
    }
}

fn busy_path(path: &Path) -> FileError {
    FileError::new(
        "busy",
        format!("file path is currently leased by another operation: {path:?}"),
    )
}

fn ancestor_descendant_conflict(ancestor: &LeaseRequest, descendant: &LeaseRequest) -> bool {
    match ancestor.access {
        PathAccess::Exclusive => true,
        PathAccess::Shared => ancestor.subtree && descendant.access == PathAccess::Exclusive,
    }
}

fn intra_batch_conflict(a: &LeaseRequest, b: &LeaseRequest) -> bool {
    if a.key == b.key {
        return true;
    }
    if b.key.starts_with(&a.key) {
        return ancestor_descendant_conflict(a, b);
    }
    if a.key.starts_with(&b.key) {
        return ancestor_descendant_conflict(b, a);
    }
    false
}

fn conflicts_with_existing(req: &LeaseRequest, existing: &LeaseCount) -> bool {
    match req.access {
        PathAccess::Shared => existing.exclusive,
        PathAccess::Exclusive => {
            existing.exclusive || existing.readers > 0 || existing.subtree_readers > 0
        }
    }
}

fn canonical_entry_key(path: &Path) -> Result<PathBuf, FileError> {
    if let (Some(parent), Some(std::path::Component::Normal(file_name))) =
        (path.parent(), path.components().next_back())
        && !parent.as_os_str().is_empty()
    {
        return Ok(canonicalize_target(parent)?.join(file_name));
    }
    Ok(canonicalize_target(path)?)
}

const MAX_LEASE_RETRIES: usize = 16;

struct RawLeaseRequest {
    path: PathBuf,
    access: PathAccess,
    subtree: bool,
    canonical_root: Option<PathBuf>,
}

fn resolve_entry_and_target(
    path: &Path,
    canonical_root: Option<&Path>,
) -> Result<(PathBuf, PathBuf), FileError> {
    let entry_key = canonical_entry_key(path)?;
    let target_key = canonicalize_target(path)?;
    if let Some(base) = canonical_root {
        let entry_parent_in_root = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                canonicalize_target(parent)?.starts_with(base)
            }
            _ => false,
        };
        let is_root_dir = target_key == base
            && fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink());
        if !(is_root_dir || entry_parent_in_root) || !target_key.starts_with(base) {
            return Err(FileError::outside(&path.to_string_lossy()));
        }
    }
    Ok((entry_key, target_key))
}

fn register_lease_requests(normalized: Vec<LeaseRequest>) -> Result<FilePathLease, FileError> {
    let mut table = lease_table()
        .lock()
        .map_err(|_| FileError::new("io", "file lease registry poisoned"))?;

    // Reject duplicate keys and bidirectional ancestor/descendant conflicts within the same batch.
    for (index, req) in normalized.iter().enumerate() {
        for other in &normalized[..index] {
            if intra_batch_conflict(other, req) {
                return Err(busy_path(&req.key));
            }
        }
    }

    for req in &normalized {
        if let Some(existing) = table.get(&req.key)
            && conflicts_with_existing(req, existing)
        {
            return Err(busy_path(&req.key));
        }
        for (other, count) in table.iter() {
            if other == &req.key {
                continue;
            }
            if req.key.starts_with(other) {
                let blocks = match req.access {
                    PathAccess::Exclusive => count.exclusive || count.subtree_readers > 0,
                    PathAccess::Shared => count.exclusive,
                };
                if blocks {
                    return Err(busy_path(&req.key));
                }
            } else if other.starts_with(&req.key) {
                let blocks = match req.access {
                    PathAccess::Exclusive => {
                        count.exclusive || count.readers > 0 || count.subtree_readers > 0
                    }
                    PathAccess::Shared => req.subtree && count.exclusive,
                };
                if blocks {
                    return Err(busy_path(&req.key));
                }
            }
        }
    }

    let mut entries = Vec::with_capacity(normalized.len());
    let mut subtrees = Vec::with_capacity(normalized.len());
    for req in normalized {
        let slot = table.entry(req.key.clone()).or_default();
        match (req.access, req.subtree) {
            (PathAccess::Shared, false) => slot.readers = slot.readers.saturating_add(1),
            (PathAccess::Shared, true) => {
                slot.subtree_readers = slot.subtree_readers.saturating_add(1);
            }
            (PathAccess::Exclusive, _) => slot.exclusive = true,
        }
        entries.push((req.key, req.access));
        subtrees.push(req.subtree);
    }
    Ok(FilePathLease { entries, subtrees })
}

fn verify_lease_still_matches(
    requests: &[RawLeaseRequest],
    expected: &[(PathBuf, PathBuf)],
) -> Result<bool, FileError> {
    for (req, (expected_entry, expected_target)) in requests.iter().zip(expected.iter()) {
        let (current_entry, current_target) =
            resolve_entry_and_target(&req.path, req.canonical_root.as_deref())?;
        if current_entry != *expected_entry || current_target != *expected_target {
            return Ok(false);
        }
    }
    Ok(true)
}

fn acquire_paths_with_hook(
    requests: Vec<RawLeaseRequest>,
    mut on_after_resolve: impl FnMut(usize),
) -> Result<FilePathLease, FileError> {
    if requests.is_empty() {
        return Ok(FilePathLease {
            entries: Vec::new(),
            subtrees: Vec::new(),
        });
    }
    // Re-verify canonical entry/target keys and sandbox boundaries AFTER registering leases
    // so a concurrent directory swap in the resolve->lock gap cannot expose an unleased target.
    for attempt in 0..MAX_LEASE_RETRIES {
        let mut resolved_pairs = Vec::with_capacity(requests.len());
        let mut normalized = Vec::with_capacity(requests.len() * 2);
        for req in &requests {
            let (entry_key, target_key) =
                resolve_entry_and_target(&req.path, req.canonical_root.as_deref())?;
            resolved_pairs.push((entry_key.clone(), target_key.clone()));
            normalized.push(LeaseRequest {
                key: entry_key.clone(),
                access: req.access,
                subtree: req.subtree,
            });
            // When the final component is a symlink (e.g. A/link -> B/file), lock BOTH
            // canonical(A)/link and canonical(B)/file so concurrent move/remove of A or
            // writes to B/file cannot race past the lease.
            if target_key != entry_key {
                normalized.push(LeaseRequest {
                    key: target_key,
                    access: req.access,
                    subtree: req.subtree,
                });
            }
        }
        on_after_resolve(attempt);
        normalized.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        let lease = register_lease_requests(normalized)?;
        if verify_lease_still_matches(&requests, &resolved_pairs)? {
            return Ok(lease);
        }
        drop(lease);
    }
    Err(busy_path(&requests[0].path))
}

fn acquire_paths_inner<I, P>(requests: I) -> Result<FilePathLease, FileError>
where
    I: IntoIterator<Item = (P, PathAccess, bool)>,
    P: AsRef<Path>,
{
    let raw = requests
        .into_iter()
        .map(|(path, access, subtree)| RawLeaseRequest {
            path: path.as_ref().to_path_buf(),
            access,
            subtree,
            canonical_root: None,
        })
        .collect();
    acquire_paths_with_hook(raw, |_| {})
}

fn acquire_single_in(
    root: Option<&Path>,
    path: &Path,
    access: PathAccess,
    subtree: bool,
) -> Result<FilePathLease, FileError> {
    let canonical_root = root.map(canonicalize_target).transpose()?;
    acquire_paths_with_hook(
        vec![RawLeaseRequest {
            path: path.to_path_buf(),
            access,
            subtree,
            canonical_root,
        }],
        |_| {},
    )
}

pub(super) fn acquire_shared_in(root: &Path, path: &Path) -> Result<FilePathLease, FileError> {
    acquire_single_in(Some(root), path, PathAccess::Shared, false)
}

pub(super) fn acquire_exclusive_in(root: &Path, path: &Path) -> Result<FilePathLease, FileError> {
    acquire_single_in(Some(root), path, PathAccess::Exclusive, false)
}

pub(super) fn acquire_exclusive_subtree_in(
    root: &Path,
    dir: &Path,
) -> Result<FilePathLease, FileError> {
    acquire_single_in(Some(root), dir, PathAccess::Exclusive, true)
}

/// Atomically acquires canonical-path leases across plugins and windows.
pub fn acquire_paths<I, P>(requests: I) -> Result<FilePathLease, FileError>
where
    I: IntoIterator<Item = (P, PathAccess)>,
    P: AsRef<Path>,
{
    acquire_paths_inner(
        requests
            .into_iter()
            .map(|(path, access)| (path, access, false)),
    )
}

/// Acquires a shared reader lease for `path` (compatible with concurrent readers, blocked by exclusive leases).
pub fn acquire_shared(path: &Path) -> Result<FilePathLease, FileError> {
    acquire_paths([(path, PathAccess::Shared)])
}

/// Acquires an exclusive lease for `path` (blocks all concurrent readers, writers, and deleters).
pub fn acquire_exclusive(path: &Path) -> Result<FilePathLease, FileError> {
    acquire_paths([(path, PathAccess::Exclusive)])
}

/// Acquires an exclusive lease for `dir` and fails with `busy` if any descendant path is currently leased.
pub fn acquire_exclusive_subtree(dir: &Path) -> Result<FilePathLease, FileError> {
    acquire_paths_inner([(dir, PathAccess::Exclusive, true)])
}

pub(super) fn relative_path(path: &str) -> Result<&str, FileError> {
    if path
        .split('/')
        .any(|part| part.is_empty() || matches!(part, "." | ".."))
        || path.contains(['\\', ':', '\0'])
    {
        return Err(FileError::outside(path));
    }
    Ok(path)
}

pub(super) fn resolve(root: &Path, path: &str) -> Result<PathBuf, FileError> {
    let base = fs::canonicalize(root)?;
    let target = base.join(relative_path(path)?);
    if !canonical_candidate(&target)?.starts_with(&base) {
        return Err(FileError::outside(path));
    }
    Ok(target)
}

fn canonical_candidate(target: &Path) -> Result<PathBuf, FileError> {
    for ancestor in target.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                let canonical = fs::canonicalize(ancestor).map_err(|error| {
                    if error.kind() == io::ErrorKind::NotFound {
                        FileError::outside(&target.to_string_lossy())
                    } else {
                        error.into()
                    }
                })?;
                return target
                    .strip_prefix(ancestor)
                    .map(|suffix| canonical.join(suffix))
                    .map_err(|_| FileError::outside(&target.to_string_lossy()));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(FileError::outside(&target.to_string_lossy()))
}

pub(super) fn metadata_kind(meta: &Metadata) -> Result<FileKind, FileError> {
    if meta.is_file() {
        Ok(FileKind::File)
    } else if meta.is_dir() {
        Ok(FileKind::Directory)
    } else {
        Err(FileError::new("not-a-file", "unsupported filesystem entry"))
    }
}

/// Opens `File` first (using `O_NONBLOCK` on Unix so FIFOs without writers never hang
/// a blocking worker), inspects `file.metadata()` on the opened descriptor to eliminate
/// path-level TOCTOU, and clears `O_NONBLOCK` once verified as a regular file.
pub(super) fn open_regular_file(path: &Path) -> Result<(File, Metadata), FileError> {
    #[cfg(any(target_vendor = "apple", target_os = "android", target_os = "linux"))]
    {
        use rustix::fs::{Mode, OFlags, fcntl_getfl, fcntl_setfl, open};
        let fd = open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        let file = File::from(fd);
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(FileError::new("not-a-file", "expected a regular file"));
        }
        if let Ok(flags) = fcntl_getfl(&file) {
            let _ = fcntl_setfl(&file, flags - OFlags::NONBLOCK);
        }
        Ok((file, meta))
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "android", target_os = "linux")))]
    {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(FileError::new("not-a-file", "expected a regular file"));
        }
        Ok((file, meta))
    }
}

pub(super) fn open_file(path: &Path) -> Result<File, FileError> {
    open_regular_file(path).map(|(file, _)| file)
}

/// Reads at most `max_bytes` from a regular file using an opened descriptor and `Read::take`,
/// returning `FileError("too-large", ...)` when the file exceeds `max_bytes`.
pub(super) fn read_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, FileError> {
    let (file, meta) = open_regular_file(path)?;
    if meta.len() > max_bytes {
        return Err(FileError::new(
            "too-large",
            format!("file exceeds maximum readable size of {max_bytes} bytes"),
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(FileError::new(
            "too-large",
            format!("file exceeds maximum readable size of {max_bytes} bytes"),
        ));
    }
    Ok(bytes)
}

pub(super) fn stat(path: &Path) -> Result<FileStat, FileError> {
    let meta = fs::metadata(path)?;
    let time = |value: io::Result<std::time::SystemTime>| {
        value
            .ok()
            .map(|value| match value.duration_since(std::time::UNIX_EPOCH) {
                Ok(elapsed) => elapsed.as_secs_f64() * 1000.0,
                Err(before) => -before.duration().as_secs_f64() * 1000.0,
            })
    };
    Ok(FileStat {
        kind: metadata_kind(&meta)?,
        size: meta.len() as f64,
        modified_at_ms: time(meta.modified()),
        created_at_ms: time(meta.created()),
        readonly: meta.permissions().readonly(),
    })
}

pub(super) fn list(root: &Path, parent: &str) -> Result<Vec<DirEntry>, FileError> {
    let path = if parent.is_empty() {
        root.to_owned()
    } else {
        resolve(root, parent)?
    };
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if parent.is_empty() {
            name.clone()
        } else {
            format!("{parent}/{name}")
        };
        let full = match resolve(root, &path) {
            Ok(full) => full,
            Err(error) if error.code() == "outside-scope" => continue,
            Err(error) => return Err(error),
        };
        let meta = fs::metadata(full)?;
        entries.push(DirEntry {
            name,
            path,
            kind: metadata_kind(&meta)?,
            size: meta.len() as f64,
        });
    }
    entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

pub(super) fn parent(path: &Path) -> Result<&Path, FileError> {
    path.parent()
        .ok_or_else(|| FileError::outside(&path.to_string_lossy()))
}

pub(super) fn copy_in(
    from_root: Option<&Path>,
    from: &Path,
    to_root: Option<&Path>,
    to: &Path,
    overwrite: bool,
) -> Result<(), FileError> {
    if from == to {
        return Err(FileError::new(
            "already-exists",
            "source equals destination",
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(from) {
        reject_nested_destination(from, to, &meta)?;
    }
    let from_base = from_root.map(canonicalize_target).transpose()?;
    let to_base = to_root.map(canonicalize_target).transpose()?;
    let _lease = acquire_paths_with_hook(
        vec![
            RawLeaseRequest {
                path: from.to_path_buf(),
                access: PathAccess::Shared,
                subtree: true,
                canonical_root: from_base,
            },
            RawLeaseRequest {
                path: to.to_path_buf(),
                access: PathAccess::Exclusive,
                subtree: true,
                canonical_root: to_base,
            },
        ],
        |_| {},
    )?;
    copy_locked(from, to, overwrite)
}

#[cfg(test)]
pub(super) fn copy(from: &Path, to: &Path, overwrite: bool) -> Result<(), FileError> {
    copy_in(None, from, None, to, overwrite)
}

fn copy_locked(from: &Path, to: &Path, overwrite: bool) -> Result<(), FileError> {
    if from == to {
        return Err(FileError::new(
            "already-exists",
            "source equals destination",
        ));
    }
    reject_nested_destination(from, to, &fs::symlink_metadata(from)?)?;
    fs::create_dir_all(parent(to)?)?;
    copy_entry(from, to, overwrite)
}

fn reject_nested_destination(from: &Path, to: &Path, metadata: &Metadata) -> Result<(), FileError> {
    if metadata.is_dir() && canonical_candidate(to)?.starts_with(fs::canonicalize(from)?) {
        return Err(FileError::outside(&to.to_string_lossy()));
    }
    Ok(())
}

fn copy_entry(from: &Path, to: &Path, overwrite: bool) -> Result<(), FileError> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return Err(FileError::outside(&from.to_string_lossy()));
    }
    if meta.is_dir() {
        if to.starts_with(from) {
            return Err(FileError::outside(&to.to_string_lossy()));
        }
        // Stage directories too, so a failed child copy leaves no partial destination.
        let temp = tempfile::tempdir_in(parent(to)?)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_entry(&entry.path(), &temp.path().join(entry.file_name()), false)?;
        }
        match rename_directory(temp.path(), to, overwrite) {
            Err(error) if overwrite && error.kind() == io::ErrorKind::DirectoryNotEmpty => {
                exchange_directories(temp.path(), to)?;
            }
            result => result?,
        }
    } else {
        let mut staged = NamedTempFile::new_in(parent(to)?)?;
        io::copy(&mut open_file(from)?, &mut staged)?;
        staged.as_file().sync_all()?;
        persist(staged, to, overwrite)?;
    }
    Ok(())
}

pub(super) fn move_entry_in(
    from_root: Option<&Path>,
    from: &Path,
    to_root: Option<&Path>,
    to: &Path,
    overwrite: bool,
) -> Result<(), FileError> {
    if from == to {
        return Ok(());
    }
    if let Ok(meta) = fs::symlink_metadata(from) {
        reject_nested_destination(from, to, &meta)?;
    }
    let from_base = from_root.map(canonicalize_target).transpose()?;
    let to_base = to_root.map(canonicalize_target).transpose()?;
    let _lease = acquire_paths_with_hook(
        vec![
            RawLeaseRequest {
                path: from.to_path_buf(),
                access: PathAccess::Exclusive,
                subtree: true,
                canonical_root: from_base,
            },
            RawLeaseRequest {
                path: to.to_path_buf(),
                access: PathAccess::Exclusive,
                subtree: true,
                canonical_root: to_base,
            },
        ],
        |_| {},
    )?;
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return Err(FileError::outside(&from.to_string_lossy()));
    }
    reject_nested_destination(from, to, &meta)?;
    fs::create_dir_all(parent(to)?)?;
    if !overwrite && meta.is_file() {
        match fs::hard_link(from, to) {
            Ok(()) => {
                fs::remove_file(from)?;
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error.into()),
            Err(_) => {}
        }
    } else {
        let result = if meta.is_dir() {
            rename_directory(from, to, overwrite)
        } else {
            fs::rename(from, to)
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error)
                if error.kind() == io::ErrorKind::CrossesDevices
                    || (overwrite
                        && meta.is_dir()
                        && error.kind() == io::ErrorKind::DirectoryNotEmpty) => {}
            Err(error) => return Err(error.into()),
        }
    }
    copy_locked(from, to, overwrite)?;
    if meta.is_dir() {
        fs::remove_dir_all(from)?;
    } else {
        fs::remove_file(from)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn move_entry(from: &Path, to: &Path, overwrite: bool) -> Result<(), FileError> {
    move_entry_in(None, from, None, to, overwrite)
}

fn rename_directory(from: &Path, to: &Path, overwrite: bool) -> io::Result<()> {
    if overwrite {
        return fs::rename(from, to);
    }
    #[cfg(any(target_vendor = "apple", target_os = "android", target_os = "linux"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(Into::into)
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "android", target_os = "linux")))]
    {
        if to.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    }
}

#[cfg(any(target_vendor = "apple", target_os = "android", target_os = "linux"))]
fn exchange_directories(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::EXCHANGE).map_err(Into::into)
}

#[cfg(not(any(target_vendor = "apple", target_os = "android", target_os = "linux")))]
fn exchange_directories(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::ErrorKind::DirectoryNotEmpty.into())
}

fn persist(file: NamedTempFile, path: &Path, overwrite: bool) -> Result<(), FileError> {
    let result = if overwrite {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    };
    result.map(|_| ()).map_err(|error| error.error.into())
}

enum Writer {
    Direct(BufWriter<File>),
    Atomic(BufWriter<NamedTempFile>, PathBuf),
}

struct OpenWriter {
    writer: Writer,
    // Field order guarantees the underlying FD/NamedTempFile closes before releasing the lease.
    _lease: FilePathLease,
}

/// An open sandbox writer. Dropping an uncommitted atomic writer removes its staging file.
#[impasto::object]
pub struct FileWriter {
    state: Mutex<Option<OpenWriter>>,
}

impl FileWriter {
    pub(super) fn open_in(
        root: Option<&Path>,
        path: PathBuf,
        append: bool,
        atomic: bool,
    ) -> Result<Self, FileError> {
        let lease = acquire_single_in(root, &path, PathAccess::Exclusive, false)?;
        fs::create_dir_all(parent(&path)?)?;
        let writer = if atomic {
            let mut staged = NamedTempFile::new_in(parent(&path)?)?;
            if append {
                match open_file(&path) {
                    Ok(mut original) => {
                        io::copy(&mut original, &mut staged)?;
                    }
                    Err(error) if error.code() == "not-found" => {}
                    Err(error) => return Err(error),
                }
            }
            Writer::Atomic(BufWriter::new(staged), path)
        } else {
            Writer::Direct(BufWriter::new(
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .append(append)
                    .truncate(!append)
                    .open(path)?,
            ))
        };
        Ok(Self {
            state: Mutex::new(Some(OpenWriter {
                writer,
                _lease: lease,
            })),
        })
    }

    #[cfg(test)]
    pub(super) fn open(path: PathBuf, append: bool, atomic: bool) -> Result<Self, FileError> {
        Self::open_in(None, path, append, atomic)
    }

    pub(super) fn write_bytes(&self, buffer: &[u8]) -> Result<(), FileError> {
        self.with_writer(|writer| writer.write_all(buffer))
    }

    fn with_writer(
        &self,
        op: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> Result<(), FileError> {
        let mut state = self.state.lock().map_err(FileError::io)?;
        match &mut state.as_mut().ok_or_else(closed)?.writer {
            Writer::Direct(writer) => op(writer)?,
            Writer::Atomic(writer, _) => op(writer)?,
        }
        Ok(())
    }

    fn commit_with_hook(&self, on_taken: impl FnOnce()) -> Result<(), FileError> {
        let open = self
            .state
            .lock()
            .map_err(FileError::io)?
            .take()
            .ok_or_else(closed)?;
        on_taken();
        let OpenWriter { writer, _lease } = open;
        let result = match writer {
            Writer::Direct(writer) => {
                let file = writer.into_inner().map_err(|error| error.into_error())?;
                file.sync_all().map_err(FileError::from)
            }
            Writer::Atomic(writer, path) => {
                let file = writer.into_inner().map_err(|error| error.into_error())?;
                file.as_file().sync_all()?;
                persist(file, &path, true)
            }
        };
        drop(_lease);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_writer_keeps_existing_contents_until_commit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("notes.txt");
        fs::write(&path, "old").unwrap();

        let writer = FileWriter::open(path.clone(), false, true).unwrap();
        writer.write_bytes(b"aborted").unwrap();
        writer.abort().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);

        let writer = FileWriter::open(path.clone(), true, true).unwrap();
        writer.write_bytes(b" and new").unwrap();
        writer.flush().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        writer.commit().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "old and new");
    }

    #[cfg(any(target_vendor = "apple", target_os = "android", target_os = "linux"))]
    #[test]
    fn directory_transfers_only_replace_existing_contents_when_requested() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("source");
        let to = root.path().join("destination");
        fs::create_dir(&from).unwrap();
        fs::create_dir(&to).unwrap();
        fs::write(from.join("new.txt"), "new").unwrap();
        fs::write(to.join("old.txt"), "old").unwrap();

        assert_eq!(
            copy(&from, &to, false).unwrap_err().code(),
            "already-exists"
        );
        assert_eq!(
            move_entry(&from, &to, false).unwrap_err().code(),
            "already-exists"
        );
        assert!(to.join("old.txt").is_file());
        copy(&from, &to, true).unwrap();
        assert!(from.join("new.txt").is_file());
        assert!(!to.join("old.txt").exists());
        fs::write(from.join("new.txt"), "moved").unwrap();
        move_entry(&from, &to, true).unwrap();
        assert!(!from.exists());
        assert_eq!(fs::read_to_string(to.join("new.txt")).unwrap(), "moved");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_external_links_and_a_directory_copy_into_its_own_alias() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        symlink(external.path(), root.path().join("external")).unwrap();
        symlink(
            external.path().join("missing"),
            root.path().join("dangling"),
        )
        .unwrap();
        for path in ["external/new/file", "dangling"] {
            assert_eq!(
                resolve(root.path(), path).unwrap_err().code(),
                "outside-scope"
            );
        }

        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        symlink(&source, root.path().join("alias")).unwrap();
        let destination = root.path().join("alias/new/copy");
        assert_eq!(
            copy(&source, &destination, false).unwrap_err().code(),
            "outside-scope"
        );
        assert!(!source.join("new").exists());
    }

    #[test]
    fn bidirectional_subtree_leases_block_conflicting_directory_and_child_ops() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("dir");
        let child = dir.join("x.txt");
        let dst = root.path().join("dst");
        let sibling = root.path().join("dir_other");
        fs::create_dir(&dir).unwrap();
        fs::create_dir(&sibling).unwrap();
        fs::write(&child, "payload").unwrap();

        // (a) Shared read on dir/x blocks move_entry(dir, ...) and copy(..., dir, true), not sibling.
        let upload_lease = acquire_shared(&child).unwrap();
        assert_eq!(move_entry(&dir, &dst, false).unwrap_err().code(), "busy");
        assert_eq!(copy(&sibling, &dir, true).unwrap_err().code(), "busy");
        assert_eq!(
            acquire_exclusive_subtree(&dir).err().unwrap().code(),
            "busy"
        );
        assert!(acquire_shared(&sibling).is_ok());
        drop(upload_lease);

        // (b) Shared subtree lease on dir blocks exclusive(dir/x) while allowing shared(dir/x).
        let copy_lease = acquire_paths_inner([(dir.as_path(), PathAccess::Shared, true)]).unwrap();
        assert_eq!(acquire_exclusive(&child).err().unwrap().code(), "busy");
        let child_reader = acquire_shared(&child).unwrap();
        drop(child_reader);
        drop(copy_lease);

        // Reverse: exclusive(dir/x) blocks shared subtree copy of dir.
        let child_writer = acquire_exclusive(&child).unwrap();
        assert_eq!(copy(&dir, &dst, false).unwrap_err().code(), "busy");
        drop(child_writer);

        // Intra-batch ancestor/descendant conflict is rejected atomically.
        assert_eq!(
            acquire_paths_inner([
                (dir.as_path(), PathAccess::Shared, true),
                (child.as_path(), PathAccess::Exclusive, false),
            ])
            .err()
            .unwrap()
            .code(),
            "busy"
        );
        assert_eq!(
            acquire_paths_inner([
                (dir.as_path(), PathAccess::Exclusive, true),
                (child.as_path(), PathAccess::Shared, false),
            ])
            .err()
            .unwrap()
            .code(),
            "busy"
        );
    }

    #[test]
    fn commit_abort_interleaving_keeps_lease_and_failed_commit_releases_lease() {
        use std::sync::Arc;
        use std::sync::mpsc;
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("item.txt");
        let writer = Arc::new(FileWriter::open(path.clone(), false, true).unwrap());
        writer.write_bytes(b"committed").unwrap();

        let (taken_tx, taken_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let commit_writer = Arc::clone(&writer);
        let commit_thread = std::thread::spawn(move || {
            commit_writer.commit_with_hook(|| {
                taken_tx.send(()).expect("signal taken");
                done_rx
                    .recv_timeout(Duration::from_secs(3))
                    .expect("wait for concurrent abort check");
            })
        });

        taken_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("wait for commit take");
        // Concurrent abort sees None and must not release commit's lease.
        writer.abort().unwrap();
        assert_eq!(acquire_exclusive(&path).err().unwrap().code(), "busy");
        done_tx.send(()).expect("release commit");
        commit_thread.join().expect("join commit").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "committed");
        assert!(acquire_exclusive(&path).is_ok());

        // Failed commit (destination replaced by directory) releases lease for immediate reopen.
        let fail_path = root.path().join("fail.txt");
        let fail_writer = FileWriter::open(fail_path.clone(), false, true).unwrap();
        fail_writer.write_bytes(b"new").unwrap();
        fs::create_dir(&fail_path).unwrap();
        assert!(fail_writer.commit().is_err());
        fs::remove_dir(&fail_path).unwrap();
        let reopened = FileWriter::open(fail_path.clone(), false, true).unwrap();
        reopened.write_bytes(b"recovered").unwrap();
        reopened.commit().unwrap();
        assert_eq!(fs::read_to_string(&fail_path).unwrap(), "recovered");
    }

    #[cfg(unix)]
    #[test]
    fn open_regular_file_rejects_writerless_fifo_without_blocking() {
        use std::sync::mpsc;
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let fifo_path = root.path().join("pipe.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("invoke mkfifo");
        assert!(status.success(), "mkfifo failed: {status}");

        let (tx, rx) = mpsc::channel();
        let join = std::thread::spawn(move || {
            let open_err = open_regular_file(&fifo_path).unwrap_err();
            let read_err = read_file_bounded(&fifo_path, 1024).unwrap_err();
            let _ = tx.send((open_err.code().to_owned(), read_err.code().to_owned()));
        });

        let (open_code, read_code) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("opening a writerless FIFO must not block");
        join.join().expect("fifo test thread");
        assert_eq!(open_code, "not-a-file");
        assert_eq!(read_code, "not-a-file");
    }

    #[cfg(unix)]
    #[test]
    fn final_component_symlink_leases_parent_entry_and_target() {
        use std::os::unix::fs::symlink;
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let dir_a = root.path().join("A");
        let dir_b = root.path().join("B");
        let dir_c = root.path().join("C");
        let dir_d = root.path().join("D");
        fs::create_dir(&dir_a).unwrap();
        fs::create_dir(&dir_b).unwrap();
        fs::create_dir(&dir_d).unwrap();
        let target = dir_b.join("file.txt");
        fs::write(&target, "original").unwrap();
        let link = dir_a.join("link.txt");
        symlink(&target, &link).unwrap();

        // Atomic writer on A/link must block moving or recursively deleting A AND writing B/file.
        let writer = Arc::new(FileWriter::open(link.clone(), false, true).unwrap());
        writer.write_bytes(b"replaced").unwrap();

        let a_clone = dir_a.clone();
        let c_clone = dir_c.clone();
        let b_file_clone = target.clone();
        let d_clone = dir_d.clone();
        let (tx, rx) = mpsc::channel();
        let racer = std::thread::spawn(move || {
            let move_a = move_entry(&a_clone, &c_clone, false)
                .unwrap_err()
                .code()
                .to_owned();
            let rm_a = acquire_exclusive_subtree(&a_clone)
                .err()
                .unwrap()
                .code()
                .to_owned();
            let write_b = acquire_exclusive(&b_file_clone)
                .err()
                .unwrap()
                .code()
                .to_owned();
            let sibling_ok = acquire_exclusive(&d_clone).is_ok();
            tx.send((move_a, rm_a, write_b, sibling_ok)).unwrap();
        });
        let (move_a, rm_a, write_b, sibling_ok) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        racer.join().unwrap();
        assert_eq!(move_a, "busy");
        assert_eq!(rm_a, "busy");
        assert_eq!(write_b, "busy");
        assert!(sibling_ok);

        writer.commit().unwrap();
        assert_eq!(fs::read_to_string(&link).unwrap(), "replaced");
        // Both parent entry and target leases are released after commit.
        assert!(acquire_exclusive(&target).is_ok());
        move_entry(&dir_a, &dir_c, false).unwrap();
        assert!(!dir_a.exists());
        assert_eq!(
            fs::read_to_string(dir_c.join("link.txt")).unwrap(),
            "replaced"
        );

        // Shared lease on a symlink still blocks moving its parent dir and exclusive target writes.
        fs::create_dir(&dir_a).unwrap();
        symlink(&target, &link).unwrap();
        let reader = acquire_shared(&link).unwrap();
        assert_eq!(move_entry(&dir_a, &dir_d, true).unwrap_err().code(), "busy");
        assert_eq!(acquire_exclusive(&target).err().unwrap().code(), "busy");
        assert!(acquire_shared(&target).is_ok());
        drop(reader);

        // Intra-batch conflict is detected after symlink expansion.
        assert_eq!(
            acquire_paths([
                (link.as_path(), PathAccess::Exclusive),
                (target.as_path(), PathAccess::Shared)
            ])
            .err()
            .unwrap()
            .code(),
            "busy"
        );
    }

    #[cfg(unix)]
    #[test]
    fn acquire_paths_revalidates_and_retries_after_directory_swap_race() {
        use std::os::unix::fs::symlink;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let root = tempfile::tempdir().unwrap();
        let canonical_root = fs::canonicalize(root.path()).unwrap();
        let dir_a = canonical_root.join("A");
        let dir_a_old = canonical_root.join("A_old");
        let dir_a_new = canonical_root.join("A_new");
        let dir_b = canonical_root.join("B");
        let dir_c = canonical_root.join("C");
        fs::create_dir(&dir_a).unwrap();
        fs::create_dir(&dir_a_new).unwrap();
        fs::create_dir(&dir_b).unwrap();
        fs::create_dir(&dir_c).unwrap();
        let target_b = dir_b.join("file.txt");
        let target_c = dir_c.join("file.txt");
        fs::write(&target_b, "old-b").unwrap();
        fs::write(&target_c, "new-c").unwrap();
        let link = dir_a.join("link.txt");
        symlink(&target_b, &link).unwrap();
        symlink(&target_c, dir_a_new.join("link.txt")).unwrap();

        let parsed = Arc::new(Barrier::new(2));
        let swapped = Arc::new(Barrier::new(2));
        let parsed_t = Arc::clone(&parsed);
        let swapped_t = Arc::clone(&swapped);
        let a_swap = dir_a.clone();
        let a_old_swap = dir_a_old;
        let a_new_swap = dir_a_new;

        let swapper = std::thread::spawn(move || {
            parsed_t.wait();
            fs::rename(&a_swap, &a_old_swap).unwrap();
            fs::rename(&a_new_swap, &a_swap).unwrap();
            swapped_t.wait();
        });

        let attempts = AtomicUsize::new(0);
        let root_key = canonicalize_target(&canonical_root).unwrap();
        let lease = acquire_paths_with_hook(
            vec![RawLeaseRequest {
                path: link.clone(),
                access: PathAccess::Exclusive,
                subtree: false,
                canonical_root: Some(root_key),
            }],
            |attempt| {
                attempts.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    parsed.wait();
                    swapped.wait();
                }
            },
        )
        .unwrap();
        swapper.join().unwrap();

        assert!(
            attempts.load(Ordering::SeqCst) >= 2,
            "expected retry after swap detected"
        );
        let expected_link = canonical_entry_key(&link).unwrap();
        let expected_c = canonicalize_target(&target_c).unwrap();
        let expected_b = canonicalize_target(&target_b).unwrap();
        let leased_keys: Vec<_> = lease.entries().iter().map(|(p, _)| p.as_path()).collect();
        assert!(leased_keys.contains(&expected_link.as_path()));
        assert!(leased_keys.contains(&expected_c.as_path()));
        assert!(!leased_keys.contains(&expected_b.as_path()));

        // Stale target B is unlocked; live entry A/link and new target C/file are locked.
        assert!(acquire_exclusive(&target_b).is_ok());
        assert_eq!(acquire_exclusive(&target_c).err().unwrap().code(), "busy");
        assert_eq!(
            move_entry(&dir_a, &root.path().join("A_moved"), false)
                .unwrap_err()
                .code(),
            "busy"
        );

        // Writing through the swapped link updates C/file while leaving B/file untouched.
        fs::write(&link, "updated-c").unwrap();
        assert_eq!(fs::read_to_string(&target_b).unwrap(), "old-b");
        assert_eq!(fs::read_to_string(&target_c).unwrap(), "updated-c");
        drop(lease);
        assert!(acquire_exclusive(&target_c).is_ok());
    }
}

fn closed() -> FileError {
    FileError::new("io", "file writer is closed")
}

#[impasto::export]
impl FileWriter {
    #[impasto::method(blocking)]
    pub fn write_text(&self, text: String) -> Result<(), FileError> {
        self.write_bytes(text.as_bytes())
    }

    #[impasto::method(blocking)]
    pub fn write(&self, data: Bytes) -> Result<(), FileError> {
        self.write_bytes(&data.0)
    }

    #[impasto::method(blocking)]
    pub fn flush(&self) -> Result<(), FileError> {
        self.with_writer(|writer| writer.flush())
    }

    #[impasto::method(blocking)]
    pub fn commit(&self) -> Result<(), FileError> {
        self.commit_with_hook(|| {})
    }

    #[impasto::method(blocking)]
    pub fn abort(&self) -> Result<(), FileError> {
        let open = self.state.lock().map_err(FileError::io)?.take();
        if let Some(open) = open {
            let OpenWriter { writer, _lease } = open;
            if let Writer::Direct(writer) = writer {
                let _ = writer.into_parts();
            } else {
                drop(writer);
            }
            drop(_lease);
        }
        Ok(())
    }
}
