//! Safe Rust wrapper and cxx FFI bridge for Tencent MMKV Core.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};

use impasto::{CanonicalPathRegistry, canonicalize_target};
use zeroize::Zeroizing;

const DEFAULT_STORE_ID: &str = "mmkv.default";
const AES128_MAX_KEY_LEN: usize = 16;
const AES256_MAX_KEY_LEN: usize = 32;

#[cfg(not(impasto_metadata))]
#[expect(
    unsafe_code,
    reason = "cxx bridge declares extern C++ bindings for MMKV"
)]
#[expect(
    unused_qualifications,
    reason = "cxx bridge macro expansion emits qualified standard library paths"
)]
mod bridge {
    #[cxx::bridge(namespace = "impasto_mmkv")]
    pub mod ffi {
        struct StringResult {
            found: bool,
            value: String,
        }

        struct DoubleResult {
            found: bool,
            value: f64,
        }

        struct BoolResult {
            found: bool,
            value: bool,
        }

        struct BytesResult {
            found: bool,
            value: Vec<u8>,
        }

        struct StoragePaths {
            real_root: String,
            kv_path: String,
            crc_path: String,
            encoded: bool,
            case_sensitive: bool,
        }

        unsafe extern "C++" {
            include!("mmkv_bridge.hpp");

            type MmkvInstance;

            fn open_handle(
                root_dir: &str,
                id: &str,
                has_crypt_key: bool,
                crypt_key: &[u8],
                aes256: bool,
            ) -> Result<UniquePtr<MmkvInstance>>;

            fn resolve_storage_paths(root_dir: &str, id: &str) -> Result<StoragePaths>;

            fn remove_storage(root_dir: &str, id: &str) -> Result<bool>;

            fn is_valid(&self) -> bool;
            fn set_string(&self, key: &str, value: &str) -> Result<bool>;
            fn get_string(&self, key: &str) -> Result<StringResult>;
            fn set_double(&self, key: &str, value: f64) -> Result<bool>;
            fn get_double(&self, key: &str) -> Result<DoubleResult>;
            fn set_bool(&self, key: &str, value: bool) -> Result<bool>;
            fn get_bool(&self, key: &str) -> Result<BoolResult>;
            fn set_bytes(&self, key: &str, value: &[u8]) -> Result<bool>;
            fn get_bytes(&self, key: &str) -> Result<BytesResult>;
            fn contains(&self, key: &str) -> Result<bool>;
            fn all_keys(&self) -> Result<Vec<String>>;
            fn count(&self) -> Result<usize>;
            fn total_size(&self) -> Result<usize>;
            fn actual_size(&self) -> Result<usize>;
            fn remove(&self, key: &str) -> Result<bool>;
            fn remove_keys(&self, keys: &[String]) -> Result<bool>;
            fn clear_all(&self) -> Result<()>;
            fn trim(&self) -> Result<()>;
            fn sync(&self) -> Result<()>;
            fn re_key(
                self: Pin<&mut MmkvInstance>,
                has_key: bool,
                key: &[u8],
                aes256: bool,
            ) -> Result<bool>;
            fn close_handle(self: Pin<&mut MmkvInstance>);
        }
    }
}

#[cfg(not(impasto_metadata))]
use bridge::ffi;

#[cfg(impasto_metadata)]
mod ffi {
    use std::pin::Pin;

    pub struct StringResult {
        pub found: bool,
        pub value: String,
    }

    pub struct DoubleResult {
        pub found: bool,
        pub value: f64,
    }

    pub struct BoolResult {
        pub found: bool,
        pub value: bool,
    }

    pub struct BytesResult {
        pub found: bool,
        pub value: Vec<u8>,
    }

    pub struct StoragePaths {
        pub real_root: String,
        pub kv_path: String,
        pub crc_path: String,
        pub encoded: bool,
        pub case_sensitive: bool,
    }

    pub struct MmkvInstance;

    pub struct UniquePtr<T>(T);

    impl<T: Unpin> UniquePtr<T> {
        pub fn as_ref(&self) -> Option<&T> {
            None
        }

        pub fn pin_mut(&mut self) -> Pin<&mut T> {
            Pin::new(&mut self.0)
        }
    }

    pub fn open_handle(
        _root_dir: &str,
        _id: &str,
        _has_crypt_key: bool,
        _crypt_key: &[u8],
        _aes256: bool,
    ) -> Result<UniquePtr<MmkvInstance>, &'static str> {
        Ok(UniquePtr(MmkvInstance))
    }

    pub fn resolve_storage_paths(root_dir: &str, id: &str) -> Result<StoragePaths, &'static str> {
        let kv_path = format!("{root_dir}/{id}");
        let crc_path = format!("{kv_path}.crc");
        Ok(StoragePaths {
            real_root: root_dir.to_owned(),
            kv_path,
            crc_path,
            encoded: false,
            case_sensitive: true,
        })
    }

    pub fn remove_storage(_root_dir: &str, _id: &str) -> Result<bool, &'static str> {
        Ok(false)
    }

    impl MmkvInstance {
        pub fn is_valid(&self) -> bool {
            false
        }
        pub fn set_string(&self, _key: &str, _value: &str) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn get_string(&self, _key: &str) -> Result<StringResult, &'static str> {
            Ok(StringResult {
                found: false,
                value: String::new(),
            })
        }
        pub fn set_double(&self, _key: &str, _value: f64) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn get_double(&self, _key: &str) -> Result<DoubleResult, &'static str> {
            Ok(DoubleResult {
                found: false,
                value: 0.0,
            })
        }
        pub fn set_bool(&self, _key: &str, _value: bool) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn get_bool(&self, _key: &str) -> Result<BoolResult, &'static str> {
            Ok(BoolResult {
                found: false,
                value: false,
            })
        }
        pub fn set_bytes(&self, _key: &str, _value: &[u8]) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn get_bytes(&self, _key: &str) -> Result<BytesResult, &'static str> {
            Ok(BytesResult {
                found: false,
                value: Vec::new(),
            })
        }
        pub fn contains(&self, _key: &str) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn all_keys(&self) -> Result<Vec<String>, &'static str> {
            Ok(Vec::new())
        }
        pub fn count(&self) -> Result<usize, &'static str> {
            Ok(0)
        }
        pub fn total_size(&self) -> Result<usize, &'static str> {
            Ok(0)
        }
        pub fn actual_size(&self) -> Result<usize, &'static str> {
            Ok(0)
        }
        pub fn remove(&self, _key: &str) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn remove_keys(&self, _keys: &[String]) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn clear_all(&self) -> Result<(), &'static str> {
            Ok(())
        }
        pub fn trim(&self) -> Result<(), &'static str> {
            Ok(())
        }
        pub fn sync(&self) -> Result<(), &'static str> {
            Ok(())
        }
        pub fn re_key(
            self: Pin<&mut Self>,
            _has_key: bool,
            _key: &[u8],
            _aes256: bool,
        ) -> Result<bool, &'static str> {
            Ok(false)
        }
        pub fn close_handle(self: Pin<&mut Self>) {}
    }
}

#[cfg(not(impasto_metadata))]
use cxx::UniquePtr;
#[cfg(impasto_metadata)]
use ffi::UniquePtr;

/// Errors returned by [`MmkvStore`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MmkvError {
    /// A store identifier, key, or directory path failed validation.
    InvalidArgument(String),
    /// A store cannot be deleted while live handles are still open.
    Busy(String),
    /// The underlying MMKV handle has already been closed.
    Closed,
    /// A filesystem operation on the store root failed.
    Io(String),
    /// The encryption key configuration is invalid or mismatches an open handle.
    CryptKeyInvalid(String),
    /// The underlying C++ MMKV engine reported a failure.
    Native(String),
}

impl fmt::Display for MmkvError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(msg)
            | Self::Busy(msg)
            | Self::Io(msg)
            | Self::CryptKeyInvalid(msg)
            | Self::Native(msg) => out.write_str(msg),
            Self::Closed => out.write_str("storage handle is closed"),
        }
    }
}

impl std::error::Error for MmkvError {}

struct MmkvHandle(UniquePtr<ffi::MmkvInstance>);

#[cfg(not(impasto_metadata))]
#[expect(
    unsafe_code,
    reason = "MMKV internally synchronizes concurrent accesses and exclusive close/rekey is guarded by RwLock"
)]
// SAFETY: MMKV guards its own operations with an internal recursive mutex, and
// `StoreInner::handle` uses an `RwLock` so `close_handle` and `re_key` only run
// under an exclusive write guard when no other call is in flight.
unsafe impl Send for MmkvHandle {}

#[cfg(not(impasto_metadata))]
#[expect(
    unsafe_code,
    reason = "MMKV internally synchronizes concurrent accesses and exclusive close/rekey is guarded by RwLock"
)]
// SAFETY: Same synchronization guarantee as `Send` above.
unsafe impl Sync for MmkvHandle {}

#[derive(Clone, PartialEq, Eq)]
struct CryptSpec {
    key: Zeroizing<Vec<u8>>,
    aes256: bool,
}

struct StoreInner {
    registry_key: PathBuf,
    registry_keys: [PathBuf; 2],
    root: PathBuf,
    id: String,
    crypt: Mutex<Option<CryptSpec>>,
    handle: RwLock<Option<MmkvHandle>>,
}

enum RegistrySlot {
    Opening {
        owner: PathBuf,
    },
    Open {
        owner: PathBuf,
        inner: Arc<StoreInner>,
        open_handles: usize,
    },
    Closing {
        owner: PathBuf,
    },
    Deleting {
        owner: PathBuf,
    },
}

struct StoreRegistry {
    entries: CanonicalPathRegistry<RegistrySlot>,
    changed: Condvar,
}

impl StoreRegistry {
    fn new() -> Self {
        Self {
            entries: CanonicalPathRegistry::new(),
            changed: Condvar::new(),
        }
    }
}

static REGISTRY: OnceLock<StoreRegistry> = OnceLock::new();

fn store_registry() -> &'static StoreRegistry {
    REGISTRY.get_or_init(StoreRegistry::new)
}

fn remove_owned_slots(
    map: &mut std::collections::BTreeMap<PathBuf, RegistrySlot>,
    keys: &[PathBuf; 2],
    predicate: impl Fn(&RegistrySlot) -> bool,
) {
    for key in keys {
        if map.get(key).is_some_and(&predicate) {
            map.remove(key);
        }
    }
}

struct OpenGuard<'a> {
    registry: &'a StoreRegistry,
    owner: PathBuf,
    keys: [PathBuf; 2],
    committed: bool,
}

impl Drop for OpenGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut map = self
                .registry
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            remove_owned_slots(
                &mut map,
                &self.keys,
                |slot| matches!(slot, RegistrySlot::Opening { owner } if owner == &self.owner),
            );
            self.registry.changed.notify_all();
        }
    }
}

struct CloseGuard<'a> {
    registry: &'a StoreRegistry,
    owner: PathBuf,
    keys: [PathBuf; 2],
}

impl Drop for CloseGuard<'_> {
    fn drop(&mut self) {
        let mut map = self
            .registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        remove_owned_slots(
            &mut map,
            &self.keys,
            |slot| matches!(slot, RegistrySlot::Closing { owner } if owner == &self.owner),
        );
        self.registry.changed.notify_all();
    }
}

struct DeleteGuard<'a> {
    registry: &'a StoreRegistry,
    owner: PathBuf,
    keys: [PathBuf; 2],
}

impl Drop for DeleteGuard<'_> {
    fn drop(&mut self) {
        let mut map = self
            .registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        remove_owned_slots(
            &mut map,
            &self.keys,
            |slot| matches!(slot, RegistrySlot::Deleting { owner } if owner == &self.owner),
        );
        self.registry.changed.notify_all();
    }
}

/// Canonical physical paths and lock keys for an MMKV store as resolved by MMKV itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStoragePaths {
    pub canonical_root: PathBuf,
    pub primary_path: PathBuf,
    pub crc_path: PathBuf,
    pub primary_key: PathBuf,
    pub crc_key: PathBuf,
    pub encoded: bool,
}

fn reject_file_symlink(path: &Path) -> Result<(), MmkvError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(MmkvError::InvalidArgument(format!(
            "storage path cannot be a symlink: {path:?}"
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(MmkvError::Io(err.to_string())),
    }
}

fn fold_key_leaf_for_case_insensitive(resolved: &Path) -> PathBuf {
    let Some(file_name) = resolved.file_name().and_then(|name| name.to_str()) else {
        return resolved.to_path_buf();
    };
    let folded = file_name.to_lowercase();
    match resolved.parent() {
        Some(parent) => parent.join(folded),
        None => PathBuf::from(folded),
    }
}

/// Resolves an MMKV store's native physical paths and registry lock keys, rejecting
/// reserved `.crc` targets and file-level symlinks without creating directories.
///
/// # Errors
/// Returns [`MmkvError::InvalidArgument`] if `id` is invalid, either path is a symlink,
/// the canonical primary filename ends with `.crc`, or both paths resolve to the same target.
pub fn resolve_storage_paths(root: &Path, id: &str) -> Result<ResolvedStoragePaths, MmkvError> {
    let id = normalize_id(Some(id))?;
    let canonical_root = canonicalize_target(root).map_err(|err| MmkvError::Io(err.to_string()))?;
    let root_str = canonical_root
        .to_str()
        .ok_or_else(|| MmkvError::InvalidArgument("storage root path is not UTF-8".into()))?;
    let native =
        ffi::resolve_storage_paths(root_str, &id).map_err(|err| MmkvError::Io(err.to_string()))?;
    let real_root = PathBuf::from(&native.real_root);
    let primary_path = PathBuf::from(&native.kv_path);
    let crc_path = PathBuf::from(&native.crc_path);

    if native.encoded
        && let Some(special_dir) = primary_path.parent()
    {
        match fs::symlink_metadata(special_dir) {
            Ok(meta) if !meta.is_dir() => {
                return Err(MmkvError::InvalidArgument(
                    "MMKV specialCharacter directory cannot be a symlink or non-directory".into(),
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(MmkvError::Io(err.to_string())),
        }
    }
    reject_file_symlink(&primary_path)?;
    reject_file_symlink(&crc_path)?;

    let primary_resolved =
        canonicalize_target(&primary_path).map_err(|err| MmkvError::Io(err.to_string()))?;
    let crc_resolved =
        canonicalize_target(&crc_path).map_err(|err| MmkvError::Io(err.to_string()))?;
    if primary_resolved
        .file_name()
        .is_some_and(|part| has_reserved_crc_suffix_bytes(part.as_encoded_bytes()))
    {
        return Err(MmkvError::InvalidArgument(
            "storage target cannot end with reserved .crc suffix".into(),
        ));
    }
    if primary_resolved == crc_resolved {
        return Err(MmkvError::InvalidArgument(
            "storage file and .crc companion resolve to the same path".into(),
        ));
    }

    let (primary_key, crc_key) = if !native.encoded && !native.case_sensitive {
        (
            fold_key_leaf_for_case_insensitive(&primary_resolved),
            fold_key_leaf_for_case_insensitive(&crc_resolved),
        )
    } else {
        (primary_resolved, crc_resolved)
    };
    if primary_key == crc_key {
        return Err(MmkvError::InvalidArgument(
            "storage file and .crc companion resolve to the same lock key".into(),
        ));
    }

    Ok(ResolvedStoragePaths {
        canonical_root: real_root,
        primary_path,
        crc_path,
        primary_key,
        crc_key,
        encoded: native.encoded,
    })
}

/// Rejects destructive open or delete operations when a store's `.crc` companion path
/// appears to be a legacy standalone MMKV database (both `<id>.crc` and `<id>.crc.crc` exist).
///
/// # Errors
/// Returns [`MmkvError::InvalidArgument`] when both companion files exist, or [`MmkvError::Io`]
/// on non-`ENOENT` filesystem metadata failures.
pub fn ensure_companion_crc_not_standalone(crc_path: &Path) -> Result<(), MmkvError> {
    let crc_exists = match fs::symlink_metadata(crc_path) {
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(MmkvError::Io(err.to_string())),
    };
    if !crc_exists {
        return Ok(());
    }
    let mut double_crc_os = crc_path.as_os_str().to_os_string();
    double_crc_os.push(".crc");
    let double_crc = PathBuf::from(double_crc_os);
    match fs::symlink_metadata(&double_crc) {
        Ok(_) => Err(MmkvError::InvalidArgument(
            "refusing to open or delete companion path that is a legacy standalone MMKV store"
                .into(),
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(MmkvError::Io(err.to_string())),
    }
}

/// Safe, thread-safe handle to a single MMKV instance inside a namespace root.
pub struct MmkvStore {
    inner: Arc<StoreInner>,
}

impl Clone for MmkvStore {
    fn clone(&self) -> Self {
        let registry = store_registry();
        let mut map = registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(RegistrySlot::Open {
            owner,
            inner,
            open_handles,
        }) = map.get_mut(&self.inner.registry_key)
            && owner == &self.inner.registry_key
            && Arc::ptr_eq(inner, &self.inner)
        {
            *open_handles = open_handles.saturating_add(1);
        }
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl Drop for MmkvStore {
    fn drop(&mut self) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let registry = store_registry();
            let close = {
                let mut map = registry
                    .entries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(RegistrySlot::Open {
                    owner,
                    inner,
                    open_handles,
                }) = map.get_mut(&self.inner.registry_key)
                    && owner == &self.inner.registry_key
                    && Arc::ptr_eq(inner, &self.inner)
                {
                    *open_handles = open_handles.saturating_sub(1);
                    if *open_handles == 0 {
                        // Transition to Closing BEFORE releasing the registry lock so
                        // concurrent open()/remove_storage() callers wait until
                        // MMKV::close() finishes on the C++ singleton.
                        for key in &self.inner.registry_keys {
                            map.insert(
                                key.clone(),
                                RegistrySlot::Closing {
                                    owner: self.inner.registry_key.clone(),
                                },
                            );
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if close {
                let _close_guard = CloseGuard {
                    registry,
                    owner: self.inner.registry_key.clone(),
                    keys: self.inner.registry_keys.clone(),
                };
                let mut guard = self
                    .inner
                    .handle
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(mut cell) = guard.take() {
                    cell.0.pin_mut().close_handle();
                }
            }
        }));
    }
}

impl fmt::Debug for MmkvStore {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("MmkvStore")
            .field("root", &self.inner.root)
            .field("id", &self.inner.id)
            .finish()
    }
}

/// Configuration for opening an [`MmkvStore`].
#[derive(Clone, Debug, Default)]
pub struct StoreConfig {
    /// Store identifier; defaults to `"mmkv.default"` when `None`.
    pub id: Option<String>,
    /// Optional encryption key bytes (up to 16 bytes for AES-128 or 32 bytes for AES-256).
    pub encryption_key: Option<Zeroizing<Vec<u8>>>,
    /// Enables AES-256 instead of AES-128 when an encryption key is provided.
    pub aes256: bool,
}

impl MmkvStore {
    /// Opens or attaches to an MMKV instance rooted under `root_dir`.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the directory cannot be created, the identifier or
    /// encryption key is invalid, an open handle uses a conflicting key, or MMKV fails to load.
    pub fn open(root_dir: impl AsRef<Path>, config: StoreConfig) -> Result<Self, MmkvError> {
        let id = normalize_id(config.id.as_deref())?;
        let crypt = validate_crypt_spec(config.encryption_key, config.aes256)?;
        let root = prepare_root(root_dir.as_ref())?;
        let resolved = resolve_storage_paths(&root, &id)?;
        let root_str = resolved
            .canonical_root
            .to_str()
            .ok_or_else(|| MmkvError::InvalidArgument("storage root path is not UTF-8".into()))?;
        let registry_keys = [resolved.primary_key, resolved.crc_key];
        let registry_key = registry_keys[0].clone();
        let registry = store_registry();

        {
            let mut map = registry
                .entries
                .lock()
                .map_err(|_| MmkvError::Native("storage registry lock poisoned".into()))?;
            loop {
                match map.get_mut(&registry_key) {
                    Some(RegistrySlot::Open {
                        owner,
                        inner,
                        open_handles,
                    }) if owner == &registry_key => {
                        let current = inner
                            .crypt
                            .lock()
                            .map_err(|_| MmkvError::Native("storage crypt lock poisoned".into()))?;
                        if *current != crypt {
                            return Err(MmkvError::CryptKeyInvalid(format!(
                                "store '{id}' is already open with a different encryption key"
                            )));
                        }
                        drop(current);
                        *open_handles = open_handles.checked_add(1).ok_or_else(|| {
                            MmkvError::Native("storage handle count overflow".into())
                        })?;
                        return Ok(Self {
                            inner: Arc::clone(inner),
                        });
                    }
                    Some(
                        RegistrySlot::Opening { owner }
                        | RegistrySlot::Closing { owner }
                        | RegistrySlot::Deleting { owner },
                    ) if owner == &registry_key => {
                        map = registry.changed.wait(map).map_err(|_| {
                            MmkvError::Native("storage registry lock poisoned".into())
                        })?;
                        continue;
                    }
                    Some(_) => {
                        return Err(MmkvError::Busy(format!(
                            "storage '{id}' conflicts with an active store or .crc companion"
                        )));
                    }
                    None => {}
                }
                if registry_keys.iter().any(|key| map.contains_key(key)) {
                    return Err(MmkvError::Busy(format!(
                        "storage '{id}' conflicts with an active store or .crc companion"
                    )));
                }
                for key in &registry_keys {
                    map.insert(
                        key.clone(),
                        RegistrySlot::Opening {
                            owner: registry_key.clone(),
                        },
                    );
                }
                break;
            }
        }

        let mut open_guard = OpenGuard {
            registry,
            owner: registry_key.clone(),
            keys: registry_keys.clone(),
            committed: false,
        };

        let (has_key, key_bytes, aes256) = match &crypt {
            Some(spec) => (true, spec.key.as_slice(), spec.aes256),
            None => (false, &[][..], false),
        };
        ensure_companion_crc_not_standalone(&resolved.crc_path)?;
        let handle = ffi::open_handle(root_str, &id, has_key, key_bytes, aes256)
            .map_err(|err| MmkvError::Native(err.to_string()))?;
        if !handle.as_ref().is_some_and(ffi::MmkvInstance::is_valid) {
            return Err(MmkvError::Native("MMKV returned an invalid handle".into()));
        }

        let inner = Arc::new(StoreInner {
            registry_key: registry_key.clone(),
            registry_keys: registry_keys.clone(),
            root,
            id,
            crypt: Mutex::new(crypt),
            handle: RwLock::new(Some(MmkvHandle(handle))),
        });
        {
            let mut map = registry
                .entries
                .lock()
                .map_err(|_| MmkvError::Native("storage registry lock poisoned".into()))?;
            for key in &registry_keys {
                map.insert(
                    key.clone(),
                    RegistrySlot::Open {
                        owner: registry_key.clone(),
                        inner: Arc::clone(&inner),
                        open_handles: 1,
                    },
                );
            }
            open_guard.committed = true;
            registry.changed.notify_all();
        }
        Ok(Self { inner })
    }

    fn with_handle<T>(&self, f: impl FnOnce(&ffi::MmkvInstance) -> T) -> Result<T, MmkvError> {
        let guard = self
            .inner
            .handle
            .read()
            .map_err(|_| MmkvError::Native("storage handle lock poisoned".into()))?;
        let cell = guard.as_ref().ok_or(MmkvError::Closed)?;
        let handle = cell.0.as_ref().ok_or(MmkvError::Closed)?;
        Ok(f(handle))
    }

    /// Stores a UTF-8 string value for `key`.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to write.
    pub fn set_string(&self, key: &str, value: &str) -> Result<bool, MmkvError> {
        validate_key(key)?;
        self.with_handle(|h| h.set_string(key, value))?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Reads a UTF-8 string value for `key`, returning `None` if absent.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to read.
    pub fn get_string(&self, key: &str) -> Result<Option<String>, MmkvError> {
        validate_key(key)?;
        let res = self
            .with_handle(|h| h.get_string(key))?
            .map_err(|err| MmkvError::Native(err.to_string()))?;
        Ok(res.found.then_some(res.value))
    }

    /// Stores a finite `f64` numeric value for `key`.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to write.
    pub fn set_number(&self, key: &str, value: f64) -> Result<bool, MmkvError> {
        validate_key(key)?;
        self.with_handle(|h| h.set_double(key, value))?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Reads a `f64` numeric value for `key`, returning `None` if absent.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to read.
    pub fn get_number(&self, key: &str) -> Result<Option<f64>, MmkvError> {
        validate_key(key)?;
        let res = self
            .with_handle(|h| h.get_double(key))?
            .map_err(|err| MmkvError::Native(err.to_string()))?;
        Ok(res.found.then_some(res.value))
    }

    /// Stores a boolean value for `key`.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to write.
    pub fn set_bool(&self, key: &str, value: bool) -> Result<bool, MmkvError> {
        validate_key(key)?;
        self.with_handle(|h| h.set_bool(key, value))?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Reads a boolean value for `key`, returning `None` if absent.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to read.
    pub fn get_bool(&self, key: &str) -> Result<Option<bool>, MmkvError> {
        validate_key(key)?;
        let res = self
            .with_handle(|h| h.get_bool(key))?
            .map_err(|err| MmkvError::Native(err.to_string()))?;
        Ok(res.found.then_some(res.value))
    }

    /// Stores arbitrary bytes for `key`.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to write.
    pub fn set_bytes(&self, key: &str, value: &[u8]) -> Result<bool, MmkvError> {
        validate_key(key)?;
        self.with_handle(|h| h.set_bytes(key, value))?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Reads arbitrary bytes for `key`, returning `None` if absent.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid, the store is closed, or MMKV fails to read.
    pub fn get_bytes(&self, key: &str) -> Result<Option<Vec<u8>>, MmkvError> {
        validate_key(key)?;
        let res = self
            .with_handle(|h| h.get_bytes(key))?
            .map_err(|err| MmkvError::Native(err.to_string()))?;
        Ok(res.found.then_some(res.value))
    }

    /// Reports whether `key` exists in the store.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid or the store is closed.
    pub fn contains(&self, key: &str) -> Result<bool, MmkvError> {
        validate_key(key)?;
        self.with_handle(|h| h.contains(key))?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Returns all keys currently stored in this instance.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the store is closed or MMKV fails to enumerate keys.
    pub fn all_keys(&self) -> Result<Vec<String>, MmkvError> {
        self.with_handle(ffi::MmkvInstance::all_keys)?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Returns the number of entries in this store.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the store is closed.
    pub fn count(&self) -> Result<usize, MmkvError> {
        self.with_handle(ffi::MmkvInstance::count)?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Returns the mapped file capacity in bytes.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the store is closed.
    pub fn total_size(&self) -> Result<usize, MmkvError> {
        self.with_handle(ffi::MmkvInstance::total_size)?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Returns the active payload size in bytes.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the store is closed.
    pub fn actual_size(&self) -> Result<usize, MmkvError> {
        self.with_handle(ffi::MmkvInstance::actual_size)?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Removes `key` if present.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if `key` is invalid or the store is closed.
    pub fn remove(&self, key: &str) -> Result<bool, MmkvError> {
        validate_key(key)?;
        self.with_handle(|h| h.remove(key))?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Removes all specified `keys` in a single batch.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if any key is invalid or the store is closed.
    pub fn remove_keys(&self, keys: &[String]) -> Result<bool, MmkvError> {
        for key in keys {
            validate_key(key)?;
        }
        self.with_handle(|h| h.remove_keys(keys))?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Removes all keys and reclaims file space.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the store is closed.
    pub fn clear_all(&self) -> Result<(), MmkvError> {
        self.with_handle(ffi::MmkvInstance::clear_all)?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Compacts the underlying memory-mapped file after deletions.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the store is closed.
    pub fn trim(&self) -> Result<(), MmkvError> {
        self.with_handle(ffi::MmkvInstance::trim)?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Flushes dirty pages to disk synchronously.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the store is closed.
    pub fn sync(&self) -> Result<(), MmkvError> {
        self.with_handle(ffi::MmkvInstance::sync)?
            .map_err(|err| MmkvError::Native(err.to_string()))
    }

    /// Rotates, enables, or clears the encryption key for this store.
    ///
    /// # Errors
    /// Returns [`MmkvError`] if the key exceeds MMKV limits or the store is closed.
    pub fn re_key(&self, encryption_key: Option<&[u8]>, aes256: bool) -> Result<bool, MmkvError> {
        let crypt = validate_crypt_spec(
            encryption_key.map(|bytes| Zeroizing::new(bytes.to_vec())),
            aes256,
        )?;
        let (has_key, key_bytes, use_aes256) = match &crypt {
            Some(spec) => (true, spec.key.as_slice(), spec.aes256),
            None => (false, &[][..], false),
        };
        let mut guard = self
            .inner
            .handle
            .write()
            .map_err(|_| MmkvError::Native("storage handle lock poisoned".into()))?;
        let cell = guard.as_mut().ok_or(MmkvError::Closed)?;
        let updated = cell
            .0
            .pin_mut()
            .re_key(has_key, key_bytes, use_aes256)
            .map_err(|err| MmkvError::Native(err.to_string()))?;
        if updated {
            let mut spec_guard = self
                .inner
                .crypt
                .lock()
                .map_err(|_| MmkvError::Native("storage crypt lock poisoned".into()))?;
            *spec_guard = crypt;
        }
        Ok(updated)
    }

    /// Removes the storage files for `id` under `root_dir` if no live handle is open.
    ///
    /// # Errors
    /// Returns [`MmkvError::Busy`] while any [`MmkvStore`] for `(root_dir, id)` is open,
    /// or [`MmkvError::InvalidArgument`] if `id` is invalid.
    pub fn remove_storage(root_dir: impl AsRef<Path>, id: &str) -> Result<bool, MmkvError> {
        let id = normalize_id(Some(id))?;
        let root_ref = root_dir.as_ref();
        if !root_ref
            .try_exists()
            .map_err(|err| MmkvError::Io(err.to_string()))?
        {
            return Ok(false);
        }
        let root = root_ref
            .canonicalize()
            .map_err(|err| MmkvError::Io(err.to_string()))?;
        let resolved = resolve_storage_paths(&root, &id)?;
        let root_str = resolved
            .canonical_root
            .to_str()
            .ok_or_else(|| MmkvError::InvalidArgument("storage root path is not UTF-8".into()))?;

        let keys = [resolved.primary_key, resolved.crc_key];
        let owner_key = keys[0].clone();
        let registry = store_registry();
        {
            let mut map = registry
                .entries
                .lock()
                .map_err(|_| MmkvError::Native("storage registry lock poisoned".into()))?;
            loop {
                match map.get(&owner_key) {
                    Some(RegistrySlot::Open { .. }) => {
                        return Err(MmkvError::Busy(format!(
                            "storage '{id}' is still open; close all handles before deleting"
                        )));
                    }
                    Some(
                        RegistrySlot::Opening { owner }
                        | RegistrySlot::Closing { owner }
                        | RegistrySlot::Deleting { owner },
                    ) if owner == &owner_key => {
                        map = registry.changed.wait(map).map_err(|_| {
                            MmkvError::Native("storage registry lock poisoned".into())
                        })?;
                        continue;
                    }
                    Some(_) => {
                        return Err(MmkvError::Busy(format!(
                            "storage '{id}' conflicts with an active store or .crc companion"
                        )));
                    }
                    None => {}
                }
                if keys.iter().any(|key| map.contains_key(key)) {
                    return Err(MmkvError::Busy(format!(
                        "storage '{id}' conflicts with an active store or .crc companion"
                    )));
                }
                for key in &keys {
                    map.insert(
                        key.clone(),
                        RegistrySlot::Deleting {
                            owner: owner_key.clone(),
                        },
                    );
                }
                break;
            }
        }
        let _delete_guard = DeleteGuard {
            registry,
            owner: owner_key,
            keys,
        };
        ensure_companion_crc_not_standalone(&resolved.crc_path)?;
        ffi::remove_storage(root_str, &id).map_err(|err| MmkvError::Io(err.to_string()))
    }
}

fn prepare_root(root_dir: &Path) -> Result<PathBuf, MmkvError> {
    fs::create_dir_all(root_dir).map_err(|err| MmkvError::Io(err.to_string()))?;
    root_dir
        .canonicalize()
        .map_err(|err| MmkvError::Io(err.to_string()))
}

fn has_reserved_crc_suffix_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".crc")
}

fn has_reserved_crc_suffix(raw: &str) -> bool {
    has_reserved_crc_suffix_bytes(raw.as_bytes())
}

const SPECIAL_CHARACTER_DIR: &str = "specialCharacter";

fn normalize_id(id: Option<&str>) -> Result<String, MmkvError> {
    let raw = id.unwrap_or(DEFAULT_STORE_ID);
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.contains(['/', '\\', '\0'])
        || raw.contains("..")
        || raw.eq_ignore_ascii_case(SPECIAL_CHARACTER_DIR)
        || has_reserved_crc_suffix(raw)
    {
        return Err(MmkvError::InvalidArgument(format!(
            "invalid storage id {raw:?}"
        )));
    }
    Ok(raw.to_owned())
}

fn validate_key(key: &str) -> Result<(), MmkvError> {
    if key.is_empty() {
        return Err(MmkvError::InvalidArgument(
            "storage key cannot be empty".into(),
        ));
    }
    Ok(())
}

fn validate_crypt_spec(
    encryption_key: Option<Zeroizing<Vec<u8>>>,
    aes256: bool,
) -> Result<Option<CryptSpec>, MmkvError> {
    let Some(key) = encryption_key else {
        return Ok(None);
    };
    if key.is_empty() {
        return Err(MmkvError::CryptKeyInvalid(
            "encryption key cannot be empty".into(),
        ));
    }
    let limit = if aes256 {
        AES256_MAX_KEY_LEN
    } else {
        AES128_MAX_KEY_LEN
    };
    if key.len() > limit {
        return Err(MmkvError::CryptKeyInvalid(format!(
            "encryption key length {} exceeds {limit} bytes",
            key.len()
        )));
    }
    Ok(Some(CryptSpec { key, aes256 }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::thread;
    use tempfile::TempDir;

    #[test]
    fn round_trips_all_value_types_and_preserves_falsy_values() {
        let dir = TempDir::new().unwrap();
        let store = MmkvStore::open(dir.path(), StoreConfig::default()).unwrap();

        assert_eq!(store.get_string("missing").unwrap(), None);
        assert_eq!(store.get_number("missing").unwrap(), None);
        assert_eq!(store.get_bool("missing").unwrap(), None);
        assert_eq!(store.get_bytes("missing").unwrap(), None);

        assert!(store.set_string("empty_str", "").unwrap());
        assert_eq!(store.get_string("empty_str").unwrap().as_deref(), Some(""));
        assert!(store.set_string("greeting", "hello 世界").unwrap());
        assert_eq!(
            store.get_string("greeting").unwrap().as_deref(),
            Some("hello 世界")
        );

        assert!(store.set_number("zero", 0.0).unwrap());
        assert_eq!(store.get_number("zero").unwrap(), Some(0.0));
        assert!(store.set_number("answer", 42.5).unwrap());
        assert_eq!(store.get_number("answer").unwrap(), Some(42.5));

        assert!(store.set_bool("flag_false", false).unwrap());
        assert_eq!(store.get_bool("flag_false").unwrap(), Some(false));
        assert!(store.set_bool("flag_true", true).unwrap());
        assert_eq!(store.get_bool("flag_true").unwrap(), Some(true));

        assert!(store.set_bytes("empty_bin", &[]).unwrap());
        assert_eq!(store.get_bytes("empty_bin").unwrap(), Some(Vec::new()));
        let bin = vec![0_u8, 1, 255, 0, 42];
        assert!(store.set_bytes("bin", &bin).unwrap());
        assert_eq!(store.get_bytes("bin").unwrap().as_deref(), Some(&bin[..]));

        assert!(store.contains("empty_str").unwrap());
        assert_eq!(store.count().unwrap(), 8);
        assert!(store.total_size().unwrap() > 0);
        assert!(store.actual_size().unwrap() > 0);

        let mut keys = store.all_keys().unwrap();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "answer",
                "bin",
                "empty_bin",
                "empty_str",
                "flag_false",
                "flag_true",
                "greeting",
                "zero"
            ]
        );

        assert!(store.remove("greeting").unwrap());
        assert_eq!(store.get_string("greeting").unwrap(), None);
        assert!(
            store
                .remove_keys(&["zero".into(), "answer".into()])
                .unwrap()
        );
        assert_eq!(store.count().unwrap(), 5);

        store.trim().unwrap();
        store.sync().unwrap();
        store.clear_all().unwrap();
        assert_eq!(store.count().unwrap(), 0);
    }

    #[test]
    fn supports_encryption_rekey_and_isolated_namespaces() {
        let dir_a = TempDir::new().unwrap();
        let dir_b = TempDir::new().unwrap();

        let key128 = b"0123456789abcdef".to_vec();
        let key256 = b"0123456789abcdef0123456789abcdef".to_vec();

        let store_a = MmkvStore::open(
            dir_a.path(),
            StoreConfig {
                id: Some("vault".into()),
                encryption_key: Some(Zeroizing::new(key128)),
                aes256: false,
            },
        )
        .unwrap();
        store_a.set_string("secret", "top-secret").unwrap();

        let store_b = MmkvStore::open(
            dir_b.path(),
            StoreConfig {
                id: Some("vault".into()),
                encryption_key: None,
                aes256: false,
            },
        )
        .unwrap();
        assert_eq!(store_b.get_string("secret").unwrap(), None);

        // Opening with a mismatched key while still alive fails.
        let mismatch = MmkvStore::open(
            dir_a.path(),
            StoreConfig {
                id: Some("vault".into()),
                encryption_key: None,
                aes256: false,
            },
        );
        assert!(matches!(mismatch, Err(MmkvError::CryptKeyInvalid(_))));

        // Rotate from AES-128 to AES-256 and reopen from disk.
        assert!(store_a.re_key(Some(&key256), true).unwrap());
        drop(store_a);

        let reopened = MmkvStore::open(
            dir_a.path(),
            StoreConfig {
                id: Some("vault".into()),
                encryption_key: Some(Zeroizing::new(key256)),
                aes256: true,
            },
        )
        .unwrap();
        assert_eq!(
            reopened.get_string("secret").unwrap().as_deref(),
            Some("top-secret")
        );
    }

    #[test]
    fn concurrent_threads_and_remove_storage_busy_guard() {
        let dir = TempDir::new().unwrap();
        let store = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("concurrent".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();

        assert!(matches!(
            MmkvStore::remove_storage(dir.path(), "concurrent"),
            Err(MmkvError::Busy(_))
        ));

        let start = Barrier::new(4);
        thread::scope(|scope| {
            for worker in 0..4 {
                let store = store.clone();
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for idx in 0..16 {
                        let key = format!("{worker}:{idx}");
                        store.set_string(&key, "ok").unwrap();
                    }
                });
            }
        });

        assert_eq!(store.count().unwrap(), 64);
        drop(store);

        assert!(MmkvStore::remove_storage(dir.path(), "concurrent").unwrap());
        let fresh = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("concurrent".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        assert_eq!(fresh.count().unwrap(), 0);
    }

    #[test]
    fn rejects_invalid_ids_keys_and_key_lengths() {
        let dir = TempDir::new().unwrap();
        for bad in ["", ".", "..", "a/b", "a\\b", "a..b"] {
            assert!(matches!(
                MmkvStore::open(
                    dir.path(),
                    StoreConfig {
                        id: Some(bad.into()),
                        ..StoreConfig::default()
                    }
                ),
                Err(MmkvError::InvalidArgument(_))
            ));
        }
        assert!(matches!(
            MmkvStore::open(
                dir.path(),
                StoreConfig {
                    id: None,
                    encryption_key: Some(Zeroizing::new(vec![1; 17])),
                    aes256: false,
                }
            ),
            Err(MmkvError::CryptKeyInvalid(_))
        ));
        assert!(matches!(
            MmkvStore::open(
                dir.path(),
                StoreConfig {
                    id: None,
                    encryption_key: Some(Zeroizing::new(vec![1; 33])),
                    aes256: true,
                }
            ),
            Err(MmkvError::CryptKeyInvalid(_))
        ));
    }

    #[test]
    fn concurrent_open_clone_drop_never_invalidates_live_handle() {
        let dir = TempDir::new().unwrap();
        let start = Barrier::new(6);
        thread::scope(|scope| {
            for worker in 0..6 {
                let root = dir.path();
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for iter in 0..40 {
                        let store = MmkvStore::open(
                            root,
                            StoreConfig {
                                id: Some("open-drop-race".into()),
                                ..StoreConfig::default()
                            },
                        )
                        .unwrap();
                        let cloned = store.clone();
                        let key = format!("w{worker}:{iter}");
                        store.set_string(&key, "alive").unwrap();
                        drop(store);
                        assert_eq!(cloned.get_string(&key).unwrap().as_deref(), Some("alive"));
                        drop(cloned);
                    }
                });
            }
        });
        assert!(MmkvStore::remove_storage(dir.path(), "open-drop-race").unwrap());
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn case_aliases_on_apfs_share_single_store_inner() {
        let dir = TempDir::new().unwrap();
        let upper = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("Default".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        let lower = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("default".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        assert!(
            Arc::ptr_eq(&upper.inner, &lower.inner),
            "APFS case-folded store IDs must share one StoreInner"
        );
        upper.set_string("k", "v").unwrap();
        assert_eq!(lower.get_string("k").unwrap().as_deref(), Some("v"));
        assert!(matches!(
            MmkvStore::remove_storage(dir.path(), "DEFAULT"),
            Err(MmkvError::Busy(_))
        ));
        drop(upper);
        drop(lower);
        assert!(MmkvStore::remove_storage(dir.path(), "default").unwrap());
    }

    #[test]
    fn crc_suffix_is_reserved_and_independent_stores_survive_reopen() {
        let dir = TempDir::new().unwrap();
        for reserved in ["alpha.crc", "alpha.CRC", ".crc"] {
            assert!(matches!(
                MmkvStore::open(
                    dir.path(),
                    StoreConfig {
                        id: Some(reserved.into()),
                        ..StoreConfig::default()
                    },
                ),
                Err(MmkvError::InvalidArgument(_))
            ));
            assert!(matches!(
                MmkvStore::remove_storage(dir.path(), reserved),
                Err(MmkvError::InvalidArgument(_))
            ));
        }

        let alpha = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("alpha".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        alpha.set_string("name", "alpha-data").unwrap();
        alpha.sync().unwrap();
        drop(alpha);

        let beta = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("beta".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        beta.set_string("name", "beta-data").unwrap();
        beta.sync().unwrap();
        drop(beta);

        assert!(MmkvStore::remove_storage(dir.path(), "alpha").unwrap());
        let beta_reopened = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("beta".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        assert_eq!(
            beta_reopened.get_string("name").unwrap().as_deref(),
            Some("beta-data")
        );
        drop(beta_reopened);
        assert!(MmkvStore::remove_storage(dir.path(), "beta").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_aliasing_primary_to_crc_and_reports_unlink_errors() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let dir = TempDir::new().unwrap();
        let primary = dir.path().join("alias");
        let crc = dir.path().join("alias.crc");
        fs::write(&crc, b"crc").unwrap();
        symlink(&crc, &primary).unwrap();
        assert!(matches!(
            MmkvStore::open(
                dir.path(),
                StoreConfig {
                    id: Some("alias".into()),
                    ..StoreConfig::default()
                },
            ),
            Err(MmkvError::InvalidArgument(_))
        ));
        assert!(matches!(
            MmkvStore::remove_storage(dir.path(), "alias"),
            Err(MmkvError::InvalidArgument(_))
        ));

        // Corrupt/unreadable .crc branch must remove both kv and .crc files when dir is writable.
        let corrupt_dir = TempDir::new().unwrap();
        let store = MmkvStore::open(
            corrupt_dir.path(),
            StoreConfig {
                id: Some("unreadable-crc".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        store.set_string("k", "v").unwrap();
        store.sync().unwrap();
        drop(store);
        let corrupt_kv = corrupt_dir.path().join("unreadable-crc");
        let corrupt_crc = corrupt_dir.path().join("unreadable-crc.crc");
        fs::set_permissions(&corrupt_crc, fs::Permissions::from_mode(0o000)).unwrap();
        let removed = MmkvStore::remove_storage(corrupt_dir.path(), "unreadable-crc").unwrap();
        assert!(removed);
        assert!(!corrupt_kv.exists());
        assert!(!corrupt_crc.exists());

        // Real unlink failure (read-only parent directory) must return Err rather than Ok(true/false).
        let ro_dir = TempDir::new().unwrap();
        let ro_store = MmkvStore::open(
            ro_dir.path(),
            StoreConfig {
                id: Some("locked-dir".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        ro_store.set_string("k", "v").unwrap();
        ro_store.sync().unwrap();
        drop(ro_store);
        let orig_mode = fs::metadata(ro_dir.path()).unwrap().permissions().mode();
        fs::set_permissions(ro_dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let remove_res = MmkvStore::remove_storage(ro_dir.path(), "locked-dir");
        fs::set_permissions(ro_dir.path(), fs::Permissions::from_mode(orig_mode)).unwrap();
        assert!(matches!(remove_res, Err(MmkvError::Io(_))));
        assert!(MmkvStore::remove_storage(ro_dir.path(), "locked-dir").unwrap());

        // File-level symlink pointing to a closed other.crc must be rejected on open and delete.
        let other_dir = TempDir::new().unwrap();
        let other_crc = other_dir.path().join("other.crc");
        fs::write(&other_crc, b"keep-crc").unwrap();
        symlink(&other_crc, other_dir.path().join("alias")).unwrap();
        assert!(matches!(
            MmkvStore::open(
                other_dir.path(),
                StoreConfig {
                    id: Some("alias".into()),
                    ..StoreConfig::default()
                },
            ),
            Err(MmkvError::InvalidArgument(_))
        ));
        assert!(matches!(
            MmkvStore::remove_storage(other_dir.path(), "alias"),
            Err(MmkvError::InvalidArgument(_))
        ));
        assert_eq!(fs::read(&other_crc).unwrap(), b"keep-crc");
    }

    #[test]
    fn protects_legacy_standalone_crc_store_across_reopen() {
        let dir = TempDir::new().unwrap();
        // Create a real MMKV store and move its files to legacy_beta.crc + legacy_beta.crc.crc.
        let seed = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("seed-legacy".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        seed.set_string("owner", "legacy-crc-store").unwrap();
        seed.sync().unwrap();
        drop(seed);

        let beta_crc = dir.path().join("beta.crc");
        let beta_crc_crc = dir.path().join("beta.crc.crc");
        fs::rename(dir.path().join("seed-legacy"), &beta_crc).unwrap();
        fs::rename(dir.path().join("seed-legacy.crc"), &beta_crc_crc).unwrap();

        assert!(matches!(
            MmkvStore::remove_storage(dir.path(), "beta"),
            Err(MmkvError::InvalidArgument(_))
        ));
        assert!(matches!(
            MmkvStore::open(
                dir.path(),
                StoreConfig {
                    id: Some("beta".into()),
                    ..StoreConfig::default()
                },
            ),
            Err(MmkvError::InvalidArgument(_))
        ));
        assert!(beta_crc.exists());
        assert!(beta_crc_crc.exists());

        // Restore legacy store under a valid ID and confirm original data survives intact.
        let restored_kv = dir.path().join("restored-legacy");
        let restored_crc = dir.path().join("restored-legacy.crc");
        fs::rename(&beta_crc, &restored_kv).unwrap();
        fs::rename(&beta_crc_crc, &restored_crc).unwrap();
        let reopened = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("restored-legacy".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        assert_eq!(
            reopened.get_string("owner").unwrap().as_deref(),
            Some("legacy-crc-store")
        );
        drop(reopened);
        assert!(MmkvStore::remove_storage(dir.path(), "restored-legacy").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn special_char_id_uses_native_paths_and_propagates_non_enoent_access_errors() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = TempDir::new().unwrap();
        let resolved_lower = resolve_storage_paths(dir.path(), "ns:vault").unwrap();
        let resolved_upper = resolve_storage_paths(dir.path(), "NS:VAULT").unwrap();
        assert!(resolved_lower.encoded);
        assert!(resolved_upper.encoded);
        assert!(
            resolved_lower
                .primary_path
                .starts_with(resolved_lower.canonical_root.join("specialCharacter"))
        );
        // Encoded IDs hash case-sensitively, so their physical paths and lock keys must stay distinct.
        assert_ne!(resolved_lower.primary_path, resolved_upper.primary_path);
        assert_ne!(resolved_lower.primary_key, resolved_upper.primary_key);

        let store = MmkvStore::open(
            dir.path(),
            StoreConfig {
                id: Some("ns:vault".into()),
                ..StoreConfig::default()
            },
        )
        .unwrap();
        store.set_string("token", "colon-ok").unwrap();
        store.sync().unwrap();
        assert!(resolved_lower.primary_path.exists());
        assert!(resolved_lower.crc_path.exists());
        drop(store);
        assert!(MmkvStore::remove_storage(dir.path(), "ns:vault").unwrap());
        assert!(!resolved_lower.primary_path.exists());
        assert!(!resolved_lower.crc_path.exists());

        // Non-ENOENT access(F_OK) failure (EACCES on 0o000 specialCharacter dir) must propagate.
        let special_dir = resolved_lower.canonical_root.join("specialCharacter");
        let orig_mode = fs::metadata(&special_dir).unwrap().permissions().mode();
        fs::set_permissions(&special_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let root_str = resolved_lower.canonical_root.to_str().unwrap();
        let eacces_res = ffi::remove_storage(root_str, "ns:vault");
        let rust_res = MmkvStore::remove_storage(dir.path(), "ns:vault");
        fs::set_permissions(&special_dir, fs::Permissions::from_mode(orig_mode)).unwrap();
        assert!(
            eacces_res.is_err(),
            "C++ access(F_OK) EACCES must not be swallowed"
        );
        assert!(matches!(rust_res, Err(MmkvError::Io(_))));

        // Non-ENOENT access(F_OK) failure (ENOTDIR when specialCharacter is a file) must propagate.
        let enotdir_dir = TempDir::new().unwrap();
        fs::write(enotdir_dir.path().join("specialCharacter"), b"not-a-dir").unwrap();
        let enotdir_root = enotdir_dir.path().canonicalize().unwrap();
        let enotdir_cpp = ffi::remove_storage(enotdir_root.to_str().unwrap(), "ns:vault");
        assert!(
            enotdir_cpp.is_err(),
            "C++ access(F_OK) ENOTDIR must not be swallowed"
        );
        assert!(matches!(
            MmkvStore::remove_storage(enotdir_dir.path(), "ns:vault"),
            Err(MmkvError::InvalidArgument(_))
        ));
    }

    #[test]
    fn normalize_id_rejects_reserved_special_character_directory_name() {
        for reserved in ["specialCharacter", "SPECIALCHARACTER", "specialcharacter"] {
            assert!(matches!(
                normalize_id(Some(reserved)),
                Err(MmkvError::InvalidArgument(_))
            ));
            assert!(matches!(
                MmkvStore::open(
                    TempDir::new().unwrap().path(),
                    StoreConfig {
                        id: Some(reserved.into()),
                        ..StoreConfig::default()
                    },
                ),
                Err(MmkvError::InvalidArgument(_))
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn remove_storage_propagates_inaccessible_ancestor_errors() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = TempDir::new().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let orig_mode = fs::metadata(&locked).unwrap().permissions().mode();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let result = MmkvStore::remove_storage(locked.join("store"), "alpha");
        fs::set_permissions(&locked, fs::Permissions::from_mode(orig_mode)).unwrap();
        assert!(
            matches!(result, Err(MmkvError::Io(_))),
            "expected Io error for inaccessible ancestor, got {result:?}"
        );
    }
}
