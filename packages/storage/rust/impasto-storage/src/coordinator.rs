//! Cross-window canonical-path lifecycle coordinator for managed secure MMKV stores.

use std::collections::VecDeque;
use std::fs;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::{Context, Poll, Waker};

use impasto::CanonicalPathRegistry;
use mmkv_sys::{MmkvStore, ResolvedStoragePaths, StoreConfig};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::kv::{StorageError, StorageHandle};
use crate::secure::{KeyScope, SCOPE_METADATA_DIR};

struct LockState {
    locked: bool,
    reserved: Option<u64>,
    waiters: VecDeque<(u64, Waker)>,
    next_id: u64,
}

struct AsyncPathLock {
    state: Mutex<LockState>,
}

impl AsyncPathLock {
    fn new() -> Self {
        Self {
            state: Mutex::new(LockState {
                locked: false,
                reserved: None,
                waiters: VecDeque::new(),
                next_id: 1,
            }),
        }
    }

    fn lock(&self) -> LockFuture<'_> {
        LockFuture {
            lock: self,
            waiter_id: None,
            acquired: false,
        }
    }

    fn handoff_locked(state: &mut LockState) -> Option<Waker> {
        if let Some((next_id, waker)) = state.waiters.pop_front() {
            state.locked = true;
            state.reserved = Some(next_id);
            Some(waker)
        } else {
            state.locked = false;
            state.reserved = None;
            None
        }
    }

    fn unlock(&self) {
        let next = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::handoff_locked(&mut state)
        };
        if let Some(waker) = next {
            waker.wake();
        }
    }
}

struct LockFuture<'a> {
    lock: &'a AsyncPathLock,
    waiter_id: Option<u64>,
    acquired: bool,
}

impl<'a> Future for LockFuture<'a> {
    type Output = AsyncPathGuard<'a>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self
            .lock
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(id) = self.waiter_id
            && state.reserved == Some(id)
        {
            state.reserved = None;
            state.waiters.retain(|(existing, _)| *existing != id);
            drop(state);
            self.waiter_id = None;
            self.acquired = true;
            return Poll::Ready(AsyncPathGuard { lock: self.lock });
        }
        if !state.locked && state.reserved.is_none() {
            state.locked = true;
            if let Some(id) = self.waiter_id.take() {
                state.waiters.retain(|(existing, _)| *existing != id);
            }
            drop(state);
            self.acquired = true;
            return Poll::Ready(AsyncPathGuard { lock: self.lock });
        }
        let id = match self.waiter_id {
            Some(existing) => existing,
            None => {
                let assigned = state.next_id;
                state.next_id = assigned.wrapping_add(1).max(1);
                self.waiter_id = Some(assigned);
                assigned
            }
        };
        if let Some((_, slot)) = state
            .waiters
            .iter_mut()
            .find(|(existing, _)| *existing == id)
        {
            slot.clone_from(cx.waker());
        } else {
            state.waiters.push_back((id, cx.waker().clone()));
        }
        Poll::Pending
    }
}

impl Drop for LockFuture<'_> {
    fn drop(&mut self) {
        if self.acquired {
            return;
        }
        let Some(id) = self.waiter_id.take() else {
            return;
        };
        let next = {
            let mut state = self
                .lock
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.reserved == Some(id) {
                // Baton holder was cancelled before polling; forward wakeup to the next waiter.
                AsyncPathLock::handoff_locked(&mut state)
            } else {
                state.waiters.retain(|(existing, _)| *existing != id);
                None
            }
        };
        if let Some(waker) = next {
            waker.wake();
        }
    }
}

struct AsyncPathGuard<'a> {
    lock: &'a AsyncPathLock,
}

impl Drop for AsyncPathGuard<'_> {
    fn drop(&mut self) {
        self.lock.unlock();
    }
}

enum ActiveEntry {
    Primary { scope: KeyScope, handles: usize },
    Sidecar { handles: usize },
}

pub(crate) struct SecurePathState {
    lock: AsyncPathLock,
    active: Mutex<Option<ActiveEntry>>,
}

impl SecurePathState {
    fn new() -> Self {
        Self {
            lock: AsyncPathLock::new(),
            active: Mutex::new(None),
        }
    }

    fn snapshot(&self) -> Result<Option<(Option<KeyScope>, usize)>, StorageError> {
        let guard = self
            .active
            .lock()
            .map_err(|_| StorageError::new("platform", "secure store scope lock poisoned"))?;
        Ok(guard.as_ref().map(|entry| match entry {
            ActiveEntry::Primary { scope, handles } => (Some(scope.clone()), *handles),
            ActiveEntry::Sidecar { handles } => (None, *handles),
        }))
    }
}

fn release_state(state: &SecurePathState) {
    let mut guard = state
        .active
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let empty = match guard.as_mut() {
        Some(ActiveEntry::Primary { handles, .. } | ActiveEntry::Sidecar { handles }) => {
            *handles = handles.saturating_sub(1);
            *handles == 0
        }
        None => false,
    };
    if empty {
        *guard = None;
    }
}

/// RAII lease tying an open managed [`StorageHandle`] to its canonical `(data, .crc)` pair.
pub(crate) struct SecureScopeLease {
    primary: Arc<SecurePathState>,
    crc: Arc<SecurePathState>,
}

impl Drop for SecureScopeLease {
    fn drop(&mut self) {
        release_state(&self.primary);
        release_state(&self.crc);
    }
}

fn acquire_pair_lease(
    primary: &Arc<SecurePathState>,
    crc: &Arc<SecurePathState>,
    scope: &KeyScope,
    id: &str,
) -> Result<SecureScopeLease, StorageError> {
    let mut primary_guard = primary
        .active
        .lock()
        .map_err(|_| StorageError::new("platform", "secure store scope lock poisoned"))?;
    match primary_guard.as_ref() {
        Some(ActiveEntry::Primary { scope: active, .. }) if active != scope => {
            return Err(scope_mismatch_error());
        }
        Some(ActiveEntry::Sidecar { .. }) => {
            return Err(busy_error(id));
        }
        _ => {}
    }
    let mut crc_guard = crc
        .active
        .lock()
        .map_err(|_| StorageError::new("platform", "secure store scope lock poisoned"))?;
    if matches!(crc_guard.as_ref(), Some(ActiveEntry::Primary { .. })) {
        return Err(busy_error(id));
    }

    match primary_guard.as_mut() {
        Some(ActiveEntry::Primary { handles, .. }) => {
            *handles = handles.checked_add(1).ok_or_else(|| {
                StorageError::new("platform", "secure store handle count overflow")
            })?;
        }
        None => {
            *primary_guard = Some(ActiveEntry::Primary {
                scope: scope.clone(),
                handles: 1,
            });
        }
        Some(ActiveEntry::Sidecar { .. }) => return Err(busy_error(id)),
    }
    match crc_guard.as_mut() {
        Some(ActiveEntry::Sidecar { handles }) => {
            *handles = handles.checked_add(1).ok_or_else(|| {
                StorageError::new("platform", "secure store handle count overflow")
            })?;
        }
        None => {
            *crc_guard = Some(ActiveEntry::Sidecar { handles: 1 });
        }
        Some(ActiveEntry::Primary { .. }) => {
            drop(crc_guard);
            drop(primary_guard);
            release_state(primary);
            return Err(busy_error(id));
        }
    }
    Ok(SecureScopeLease {
        primary: Arc::clone(primary),
        crc: Arc::clone(crc),
    })
}

struct SecureStoreCoordinator {
    entries: CanonicalPathRegistry<Weak<SecurePathState>>,
}

impl SecureStoreCoordinator {
    fn new() -> Self {
        Self {
            entries: CanonicalPathRegistry::new(),
        }
    }

    fn state_for(&self, canonical_key: &Path) -> Result<Arc<SecurePathState>, StorageError> {
        self.entries
            .get_or_try_init(canonical_key, |_| Ok(Arc::new(SecurePathState::new())))
            .map_err(|err: std::io::Error| StorageError::new("io", err.to_string()))
    }
}

fn coordinator() -> &'static SecureStoreCoordinator {
    static COORDINATOR: OnceLock<SecureStoreCoordinator> = OnceLock::new();
    COORDINATOR.get_or_init(SecureStoreCoordinator::new)
}

fn scope_mismatch_error() -> StorageError {
    StorageError::invalid("secure storage service/accessGroup does not match existing store scope")
}

fn busy_error(id: &str) -> StorageError {
    StorageError::new(
        "busy",
        format!("storage '{id}' or its .crc companion is currently in use"),
    )
}

fn resolve_store_paths(root: &Path, id: &str) -> Result<ResolvedStoragePaths, StorageError> {
    if id.eq_ignore_ascii_case(SCOPE_METADATA_DIR) {
        return Err(StorageError::invalid(format!(
            "invalid secure storage id {id:?}"
        )));
    }
    Ok(mmkv_sys::resolve_storage_paths(root, id)?)
}

fn check_optional_regular_dir(dir: &Path) -> Result<bool, StorageError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if !meta.is_dir() => Err(StorageError::new(
            "io",
            "secure storage metadata directory is not a regular directory",
        )),
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(StorageError::new("io", err.to_string())),
    }
}

struct MetadataPaths {
    scope_root: PathBuf,
    scope_dir: PathBuf,
    scope_file: PathBuf,
    legacy_file: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MetadataOrigin {
    Primary,
    Legacy,
    Both,
}

fn metadata_paths(
    canonical_root: &Path,
    primary_path: &Path,
    id: &str,
    encoded: bool,
) -> Result<MetadataPaths, StorageError> {
    let scope_root = canonical_root.join(SCOPE_METADATA_DIR);
    check_optional_regular_dir(&scope_root)?;
    let relative = primary_path
        .strip_prefix(canonical_root)
        .map_err(|_| StorageError::invalid("secure storage path escapes root directory"))?;
    let scope_file = scope_root.join(relative);
    let scope_dir = scope_file
        .parent()
        .ok_or_else(|| StorageError::invalid("invalid secure storage metadata path"))?
        .to_path_buf();
    check_optional_regular_dir(&scope_dir)?;
    let legacy_candidate = scope_root.join(id);
    let legacy_file = if encoded && legacy_candidate != scope_file {
        Some(legacy_candidate)
    } else {
        None
    };
    Ok(MetadataPaths {
        scope_root,
        scope_dir,
        scope_file,
        legacy_file,
    })
}

fn sync_dir(dir: &Path) -> Result<(), StorageError> {
    #[cfg(unix)]
    {
        fs::File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(|err| StorageError::new("io", err.to_string()))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

fn ordered_states(
    primary_key: &Path,
    crc_key: &Path,
    primary: &Arc<SecurePathState>,
    crc: &Arc<SecurePathState>,
) -> Result<(Arc<SecurePathState>, Arc<SecurePathState>), StorageError> {
    if Arc::ptr_eq(primary, crc) {
        return Err(StorageError::invalid(
            "secure storage file and .crc companion resolve to the same lock state",
        ));
    }
    if primary_key <= crc_key {
        Ok((Arc::clone(primary), Arc::clone(crc)))
    } else {
        Ok((Arc::clone(crc), Arc::clone(primary)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopeState {
    Active,
    DeletingFiles,
    DeletingKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PersistedScope {
    state: ScopeState,
    scope: KeyScope,
}

fn encode_scope(scope: &KeyScope, state: ScopeState) -> String {
    let state_text = match state {
        ScopeState::Active => "active",
        ScopeState::DeletingFiles => "deleting_files",
        ScopeState::DeletingKey => "deleting_key",
    };
    let mut out = format!("v2\nstate={state_text}\n");
    for (label, value) in [
        ("service", scope.service.as_deref()),
        ("accessGroup", scope.access_group.as_deref()),
    ] {
        out.push_str(label);
        out.push('=');
        match value {
            Some(text) => {
                out.push_str(&text.len().to_string());
                out.push(':');
                out.push_str(text);
            }
            None => out.push('-'),
        }
        out.push('\n');
    }
    out
}

fn decode_field<'a>(
    input: &'a str,
    label: &str,
) -> Result<(Option<String>, &'a str), StorageError> {
    let rest = input
        .strip_prefix(label)
        .and_then(|s| s.strip_prefix('='))
        .ok_or_else(|| StorageError::new("io", "corrupt secure storage scope metadata"))?;
    if let Some(after) = rest.strip_prefix("-\n") {
        return Ok((None, after));
    }
    let (len_str, after_colon) = rest
        .split_once(':')
        .ok_or_else(|| StorageError::new("io", "corrupt secure storage scope metadata"))?;
    let len: usize = len_str
        .parse()
        .map_err(|_| StorageError::new("io", "corrupt secure storage scope metadata"))?;
    if after_colon.len() <= len || !after_colon.is_char_boundary(len) {
        return Err(StorageError::new(
            "io",
            "corrupt secure storage scope metadata",
        ));
    }
    let value = &after_colon[..len];
    let tail = after_colon[len..]
        .strip_prefix('\n')
        .ok_or_else(|| StorageError::new("io", "corrupt secure storage scope metadata"))?;
    Ok((Some(value.to_owned()), tail))
}

fn decode_scope(text: &str) -> Result<PersistedScope, StorageError> {
    let (state, rest) = if let Some(rest) = text.strip_prefix("v2\n") {
        let rest = rest
            .strip_prefix("state=")
            .ok_or_else(|| StorageError::new("io", "corrupt secure storage scope metadata"))?;
        let (state_raw, rest) = rest
            .split_once('\n')
            .ok_or_else(|| StorageError::new("io", "corrupt secure storage scope metadata"))?;
        let state = match state_raw {
            "active" => ScopeState::Active,
            "deleting_files" => ScopeState::DeletingFiles,
            "deleting_key" => ScopeState::DeletingKey,
            _ => {
                return Err(StorageError::new(
                    "io",
                    "unsupported secure storage scope state",
                ));
            }
        };
        (state, rest)
    } else if let Some(rest) = text.strip_prefix("v1\n") {
        (ScopeState::Active, rest)
    } else {
        return Err(StorageError::new(
            "io",
            "unsupported secure storage scope metadata",
        ));
    };
    let (service, rest) = decode_field(rest, "service")?;
    let (access_group, rest) = decode_field(rest, "accessGroup")?;
    if !rest.is_empty() {
        return Err(StorageError::new(
            "io",
            "corrupt secure storage scope metadata",
        ));
    }
    Ok(PersistedScope {
        state,
        scope: KeyScope {
            service,
            access_group,
        },
    })
}

fn read_persisted_scope(path: &Path) -> Result<Option<PersistedScope>, StorageError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return Err(StorageError::new(
                "io",
                "secure storage scope metadata is not a regular file",
            ));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(StorageError::new("io", err.to_string())),
    }
    match fs::read_to_string(path) {
        Ok(text) => decode_scope(&text).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(StorageError::new("io", err.to_string())),
    }
}

fn write_persisted_scope(
    scope_root: &Path,
    dir: &Path,
    path: &Path,
    scope: &KeyScope,
    state: ScopeState,
) -> Result<(), StorageError> {
    let root_existed = check_optional_regular_dir(scope_root)?;
    let dir_existed = check_optional_regular_dir(dir)?;
    fs::create_dir_all(dir).map_err(|err| StorageError::new("io", err.to_string()))?;
    if !check_optional_regular_dir(scope_root)? || !check_optional_regular_dir(dir)? {
        return Err(StorageError::new(
            "io",
            "secure storage metadata directory is unavailable",
        ));
    }
    let encoded = encode_scope(scope, state);
    let mut temp =
        NamedTempFile::new_in(dir).map_err(|err| StorageError::new("io", err.to_string()))?;
    temp.write_all(encoded.as_bytes())
        .map_err(|err| StorageError::new("io", err.to_string()))?;
    temp.as_file()
        .sync_all()
        .map_err(|err| StorageError::new("io", err.to_string()))?;
    temp.persist(path)
        .map(|_| ())
        .map_err(|err| StorageError::new("io", err.error.to_string()))?;
    sync_dir(dir)?;
    if !dir_existed && dir != scope_root {
        sync_dir(scope_root)?;
    }
    if !root_existed && let Some(parent) = scope_root.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

fn remove_persisted_scope(dir: &Path, path: &Path) -> Result<(), StorageError> {
    match fs::remove_file(path) {
        Ok(()) => sync_dir(dir),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StorageError::new("io", err.to_string())),
    }
}

fn read_persisted_scopes(
    meta: &MetadataPaths,
) -> Result<Option<(PersistedScope, MetadataOrigin)>, StorageError> {
    let primary = read_persisted_scope(&meta.scope_file)?;
    let legacy = match &meta.legacy_file {
        Some(path) => read_persisted_scope(path)?,
        None => None,
    };
    match (primary, legacy) {
        (Some(a), Some(b)) if a != b => Err(StorageError::invalid(
            "conflicting secure storage scope metadata between new and legacy paths",
        )),
        (Some(a), Some(_)) => Ok(Some((a, MetadataOrigin::Both))),
        (Some(a), None) => Ok(Some((a, MetadataOrigin::Primary))),
        (None, Some(b)) => Ok(Some((b, MetadataOrigin::Legacy))),
        (None, None) => Ok(None),
    }
}

fn persist_metadata_transition(
    meta: &MetadataPaths,
    origin: MetadataOrigin,
    scope: &KeyScope,
    state: ScopeState,
) -> Result<MetadataOrigin, StorageError> {
    match origin {
        MetadataOrigin::Legacy => {
            let legacy_file = meta
                .legacy_file
                .as_deref()
                .ok_or_else(|| StorageError::invalid("missing legacy metadata path"))?;
            write_persisted_scope(
                &meta.scope_root,
                &meta.scope_root,
                legacy_file,
                scope,
                state,
            )?;
            Ok(MetadataOrigin::Legacy)
        }
        MetadataOrigin::Both => {
            // Remove the already-verified identical legacy marker before mutating the new marker
            // so a crash between the two operations never produces conflicting state files.
            if let Some(legacy_file) = meta.legacy_file.as_deref() {
                remove_persisted_scope(&meta.scope_root, legacy_file)?;
            }
            write_persisted_scope(
                &meta.scope_root,
                &meta.scope_dir,
                &meta.scope_file,
                scope,
                state,
            )?;
            Ok(MetadataOrigin::Primary)
        }
        MetadataOrigin::Primary => {
            write_persisted_scope(
                &meta.scope_root,
                &meta.scope_dir,
                &meta.scope_file,
                scope,
                state,
            )?;
            Ok(MetadataOrigin::Primary)
        }
    }
}

fn remove_all_persisted_scopes(meta: &MetadataPaths) -> Result<(), StorageError> {
    remove_persisted_scope(&meta.scope_dir, &meta.scope_file)?;
    if let Some(legacy_file) = meta.legacy_file.as_deref() {
        remove_persisted_scope(&meta.scope_root, legacy_file)?;
    }
    Ok(())
}

struct MetadataRollback<'a> {
    scope_dir: &'a Path,
    scope_file: &'a Path,
    primary_path: &'a Path,
    crc_path: &'a Path,
    armed: bool,
}

impl MetadataRollback<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }

    fn rollback_if_files_absent(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        // Only remove the newly created ownership marker when we can prove neither store file
        // exists on disk; otherwise keep active metadata so files never exist without ownership.
        if store_files_both_absent(self.primary_path, self.crc_path).unwrap_or(false) {
            let _ = remove_persisted_scope(self.scope_dir, self.scope_file);
        }
    }
}

impl Drop for MetadataRollback<'_> {
    fn drop(&mut self) {
        self.rollback_if_files_absent();
    }
}

fn store_files_both_absent(primary_path: &Path, crc_path: &Path) -> Result<bool, StorageError> {
    for path in [primary_path, crc_path] {
        match fs::symlink_metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return Ok(false),
            Err(err) => return Err(StorageError::new("io", err.to_string())),
        }
    }
    Ok(true)
}

fn verify_store_files_absent(primary_path: &Path, crc_path: &Path) -> Result<(), StorageError> {
    for path in [primary_path, crc_path] {
        match fs::symlink_metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(StorageError::new(
                    "io",
                    "secure storage files still exist on disk; refusing to delete master key",
                ));
            }
            Err(err) => return Err(StorageError::new("io", err.to_string())),
        }
    }
    Ok(())
}

fn verify_scope_consistency(
    primary: &SecurePathState,
    crc: &SecurePathState,
    meta: &MetadataPaths,
    requested: &KeyScope,
    id: &str,
) -> Result<Option<(PersistedScope, MetadataOrigin)>, StorageError> {
    if let Some((active_scope, handles)) = primary.snapshot()?
        && handles > 0
    {
        match active_scope {
            Some(active) if active != *requested => return Err(scope_mismatch_error()),
            None => return Err(busy_error(id)),
            Some(_) => {}
        }
    }
    if let Some((Some(_), handles)) = crc.snapshot()?
        && handles > 0
    {
        return Err(busy_error(id));
    }
    let persisted = read_persisted_scopes(meta)?;
    if let Some((existing, _)) = persisted.as_ref()
        && existing.scope != *requested
    {
        return Err(scope_mismatch_error());
    }
    Ok(persisted)
}

/// Serializes the full `(verify scope -> persist ownership -> fetch master key -> open MMKV)`
/// lifecycle across windows for the canonical `(store, .crc)` path pair.
pub(crate) async fn open_secure_coordinated<FetchKey, FetchFut, OpenFn, OpenFut>(
    root: PathBuf,
    id: String,
    scope: KeyScope,
    fetch_key: FetchKey,
    open_store: OpenFn,
) -> Result<StorageHandle, StorageError>
where
    FetchKey: FnOnce() -> FetchFut,
    FetchFut: Future<Output = Result<Zeroizing<Vec<u8>>, StorageError>>,
    OpenFn: FnOnce(PathBuf, StoreConfig, SecureScopeLease) -> OpenFut,
    OpenFut: Future<Output = Result<StorageHandle, StorageError>>,
{
    fs::create_dir_all(&root).map_err(|err| StorageError::new("io", err.to_string()))?;
    let resolved = resolve_store_paths(&root, &id)?;
    let meta = metadata_paths(
        &resolved.canonical_root,
        &resolved.primary_path,
        &id,
        resolved.encoded,
    )?;
    let primary_state = coordinator().state_for(&resolved.primary_key)?;
    let crc_state = coordinator().state_for(&resolved.crc_key)?;
    let (first, second) = ordered_states(
        &resolved.primary_key,
        &resolved.crc_key,
        &primary_state,
        &crc_state,
    )?;
    let _g1 = first.lock.lock().await;
    let _g2 = second.lock.lock().await;

    let persisted = verify_scope_consistency(&primary_state, &crc_state, &meta, &scope, &id)?;
    if persisted.as_ref().is_some_and(|(entry, _)| {
        matches!(
            entry.state,
            ScopeState::DeletingFiles | ScopeState::DeletingKey
        )
    }) {
        return Err(StorageError::new(
            "busy",
            "secure storage deletion is incomplete; retry deleteSecureStorage to finish cleanup before reopening",
        ));
    }
    mmkv_sys::ensure_companion_crc_not_standalone(&resolved.crc_path)?;

    let mut rollback = if persisted.is_none() {
        if !store_files_both_absent(&resolved.primary_path, &resolved.crc_path)? {
            return Err(StorageError::invalid(
                "secure storage files exist without ownership scope metadata; refusing to open",
            ));
        }
        // Persist ownership before fetching the master key or creating store files so no
        // crash/cancellation window can leave store files without an ownership marker.
        write_persisted_scope(
            &meta.scope_root,
            &meta.scope_dir,
            &meta.scope_file,
            &scope,
            ScopeState::Active,
        )?;
        MetadataRollback {
            scope_dir: &meta.scope_dir,
            scope_file: &meta.scope_file,
            primary_path: &resolved.primary_path,
            crc_path: &resolved.crc_path,
            armed: true,
        }
    } else {
        MetadataRollback {
            scope_dir: &meta.scope_dir,
            scope_file: &meta.scope_file,
            primary_path: &resolved.primary_path,
            crc_path: &resolved.crc_path,
            armed: false,
        }
    };

    let key = fetch_key().await?;
    if key.is_empty() {
        rollback.rollback_if_files_absent();
        return Err(StorageError::new(
            "crypt",
            "managed secure storage requires a non-empty encryption key",
        ));
    }

    let lease = acquire_pair_lease(&primary_state, &crc_state, &scope, &id)?;
    let config = StoreConfig {
        id: Some(id),
        encryption_key: Some(key),
        aes256: true,
    };
    let handle = open_store(root, config, lease).await?;
    rollback.disarm();
    Ok(handle)
}

/// Serializes the full three-phase deletion lifecycle across windows for the canonical
/// `(store, .crc)` path pair:
/// `active -> deleting_files (persisted before unlink) -> deleting_key (persisted after both
/// files are confirmed NotFound) -> delete_key -> remove metadata`.
pub(crate) async fn delete_secure_coordinated<RemoveFn, RemoveFut, DeleteKey, DeleteFut>(
    root: PathBuf,
    id: String,
    scope: KeyScope,
    remove_store: RemoveFn,
    delete_key: DeleteKey,
) -> Result<bool, StorageError>
where
    RemoveFn: FnOnce(PathBuf, String) -> RemoveFut,
    RemoveFut: Future<Output = Result<bool, StorageError>>,
    DeleteKey: FnOnce() -> DeleteFut,
    DeleteFut: Future<Output = Result<(), StorageError>>,
{
    if !root
        .try_exists()
        .map_err(|err| StorageError::new("io", err.to_string()))?
    {
        return Ok(false);
    }
    let resolved = resolve_store_paths(&root, &id)?;
    let meta = metadata_paths(
        &resolved.canonical_root,
        &resolved.primary_path,
        &id,
        resolved.encoded,
    )?;
    let primary_state = coordinator().state_for(&resolved.primary_key)?;
    let crc_state = coordinator().state_for(&resolved.crc_key)?;
    let (first, second) = ordered_states(
        &resolved.primary_key,
        &resolved.crc_key,
        &primary_state,
        &crc_state,
    )?;
    let _g1 = first.lock.lock().await;
    let _g2 = second.lock.lock().await;

    let persisted = verify_scope_consistency(&primary_state, &crc_state, &meta, &scope, &id)?;
    if primary_state.snapshot()?.is_some_and(|(_, h)| h > 0)
        || crc_state.snapshot()?.is_some_and(|(_, h)| h > 0)
    {
        return Err(busy_error(&id));
    }

    match persisted {
        None => {
            if store_files_both_absent(&resolved.primary_path, &resolved.crc_path)? {
                return Ok(false);
            }
            return Err(StorageError::invalid(
                "secure storage files exist without ownership scope metadata; refusing to delete",
            ));
        }
        Some((entry, origin)) => match entry.state {
            ScopeState::DeletingKey => {
                // Never call remove_store when retrying deleting_key: if a new file appeared,
                // abort immediately without disturbing the new file or deleting its key.
                verify_store_files_absent(&resolved.primary_path, &resolved.crc_path)?;
            }
            ScopeState::DeletingFiles => {
                mmkv_sys::ensure_companion_crc_not_standalone(&resolved.crc_path)?;
                let _removed = remove_store(root, id).await?;
                verify_store_files_absent(&resolved.primary_path, &resolved.crc_path)?;
                if let Some(data_parent) = resolved.primary_path.parent() {
                    sync_dir(data_parent)?;
                }
                persist_metadata_transition(&meta, origin, &scope, ScopeState::DeletingKey)?;
            }
            ScopeState::Active => {
                mmkv_sys::ensure_companion_crc_not_standalone(&resolved.crc_path)?;
                let origin =
                    persist_metadata_transition(&meta, origin, &scope, ScopeState::DeletingFiles)?;
                let _removed = remove_store(root, id).await?;
                verify_store_files_absent(&resolved.primary_path, &resolved.crc_path)?;
                if let Some(data_parent) = resolved.primary_path.parent() {
                    sync_dir(data_parent)?;
                }
                persist_metadata_transition(&meta, origin, &scope, ScopeState::DeletingKey)?;
            }
        },
    }

    delete_key().await?;
    remove_all_persisted_scopes(&meta)?;
    Ok(true)
}

pub(crate) fn remove_mmkv_storage(root: &Path, id: &str) -> Result<bool, StorageError> {
    Ok(MmkvStore::remove_storage(root, id)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    struct CountWaker(AtomicUsize);
    impl Wake for CountWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn cancelled_baton_holder_forwards_wakeup_to_next_waiter() {
        let lock = AsyncPathLock::new();
        let waker_a = Waker::from(Arc::new(CountWaker(AtomicUsize::new(0))));
        let wake_b_count = Arc::new(CountWaker(AtomicUsize::new(0)));
        let wake_c_count = Arc::new(CountWaker(AtomicUsize::new(0)));
        let waker_b = Waker::from(Arc::clone(&wake_b_count));
        let waker_c = Waker::from(Arc::clone(&wake_c_count));

        let mut cx_a = Context::from_waker(&waker_a);
        let mut cx_b = Context::from_waker(&waker_b);
        let mut cx_c = Context::from_waker(&waker_c);

        let mut fut_a = std::pin::pin!(lock.lock());
        let guard_a = match fut_a.as_mut().poll(&mut cx_a) {
            Poll::Ready(guard) => guard,
            Poll::Pending => panic!("A should acquire uncontended lock"),
        };

        let mut fut_b = Box::pin(lock.lock());
        assert!(matches!(fut_b.as_mut().poll(&mut cx_b), Poll::Pending));
        let mut fut_c = std::pin::pin!(lock.lock());
        assert!(matches!(fut_c.as_mut().poll(&mut cx_c), Poll::Pending));

        // Release A: wakes B (reserving baton for B).
        drop(guard_a);
        assert_eq!(wake_b_count.0.load(Ordering::SeqCst), 1);
        assert_eq!(wake_c_count.0.load(Ordering::SeqCst), 0);

        // Cancel B BEFORE B is polled again: wakeup must transfer deterministically to C.
        drop(fut_b);
        assert_eq!(wake_c_count.0.load(Ordering::SeqCst), 1);

        // C must immediately acquire the lock.
        let guard_c = match fut_c.as_mut().poll(&mut cx_c) {
            Poll::Ready(guard) => guard,
            Poll::Pending => panic!("C must acquire after B was cancelled pre-poll"),
        };
        // A newcomer D waits until C drops.
        let wake_d_count = Arc::new(CountWaker(AtomicUsize::new(0)));
        let waker_d = Waker::from(Arc::clone(&wake_d_count));
        let mut cx_d = Context::from_waker(&waker_d);
        let mut fut_d = std::pin::pin!(lock.lock());
        assert!(matches!(fut_d.as_mut().poll(&mut cx_d), Poll::Pending));
        drop(guard_c);
        assert_eq!(wake_d_count.0.load(Ordering::SeqCst), 1);
        assert!(matches!(fut_d.as_mut().poll(&mut cx_d), Poll::Ready(_)));
    }

    #[test]
    fn ordered_states_rejects_aliased_arc_and_decodes_v1_as_active() {
        let state = Arc::new(SecurePathState::new());
        let p = Path::new("/tmp/a");
        assert!(ordered_states(p, p, &state, &state).is_err());

        let v1 = decode_scope("v1\nservice=3:svc\naccessGroup=-\n").unwrap();
        assert_eq!(v1.state, ScopeState::Active);
        assert_eq!(v1.scope.service.as_deref(), Some("svc"));
        assert_eq!(v1.scope.access_group, None);

        let v2_files = encode_scope(&v1.scope, ScopeState::DeletingFiles);
        let decoded_files = decode_scope(&v2_files).unwrap();
        assert_eq!(decoded_files.state, ScopeState::DeletingFiles);
        assert_eq!(decoded_files.scope, v1.scope);

        let v2 = encode_scope(&v1.scope, ScopeState::DeletingKey);
        let decoded = decode_scope(&v2).unwrap();
        assert_eq!(decoded.state, ScopeState::DeletingKey);
        assert_eq!(decoded.scope, v1.scope);
    }
}
