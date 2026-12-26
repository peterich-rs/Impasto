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

            fn remove_storage(root_dir: &str, id: &str) -> bool;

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

    pub fn remove_storage(_root_dir: &str, _id: &str) -> bool {
        false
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
    root: PathBuf,
    id: String,
    crypt: Mutex<Option<CryptSpec>>,
    handle: RwLock<Option<MmkvHandle>>,
}

enum RegistrySlot {
    Opening,
    Open {
        inner: Arc<StoreInner>,
        open_handles: usize,
    },
    Closing,
    Deleting,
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

struct OpenGuard<'a> {
    registry: &'a StoreRegistry,
    key: PathBuf,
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
            if matches!(map.get(&self.key), Some(RegistrySlot::Opening)) {
                map.remove(&self.key);
            }
            self.registry.changed.notify_all();
        }
    }
}

struct CloseGuard<'a> {
    registry: &'a StoreRegistry,
    key: PathBuf,
}

impl Drop for CloseGuard<'_> {
    fn drop(&mut self) {
        let mut map = self
            .registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(map.get(&self.key), Some(RegistrySlot::Closing)) {
            map.remove(&self.key);
        }
        self.registry.changed.notify_all();
    }
}

struct DeleteGuard<'a> {
    registry: &'a StoreRegistry,
    key: PathBuf,
}

impl Drop for DeleteGuard<'_> {
    fn drop(&mut self) {
        let mut map = self
            .registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(map.get(&self.key), Some(RegistrySlot::Deleting)) {
            map.remove(&self.key);
        }
        self.registry.changed.notify_all();
    }
}

fn canonical_store_key(root: &Path, id: &str) -> Result<PathBuf, MmkvError> {
    let canonical_root = canonicalize_target(root).map_err(|err| MmkvError::Io(err.to_string()))?;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let leaf = id.to_lowercase();
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let leaf = id;
    Ok(canonical_root.join(leaf))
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
            inner,
            open_handles,
        }) = map.get_mut(&self.inner.registry_key)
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
                    inner,
                    open_handles,
                }) = map.get_mut(&self.inner.registry_key)
                    && Arc::ptr_eq(inner, &self.inner)
                {
                    *open_handles = open_handles.saturating_sub(1);
                    if *open_handles == 0 {
                        // Transition to Closing BEFORE releasing the registry lock so
                        // concurrent open()/remove_storage() callers wait until
                        // MMKV::close() finishes on the C++ singleton.
                        map.insert(self.inner.registry_key.clone(), RegistrySlot::Closing);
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
                    key: self.inner.registry_key.clone(),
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
        let root_str = root
            .to_str()
            .ok_or_else(|| MmkvError::InvalidArgument("storage root path is not UTF-8".into()))?;
        let registry_key = canonical_store_key(&root, &id)?;
        let registry = store_registry();

        {
            let mut map = registry
                .entries
                .lock()
                .map_err(|_| MmkvError::Native("storage registry lock poisoned".into()))?;
            loop {
                match map.get_mut(&registry_key) {
                    Some(RegistrySlot::Open {
                        inner,
                        open_handles,
                    }) => {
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
                        RegistrySlot::Opening | RegistrySlot::Closing | RegistrySlot::Deleting,
                    ) => {
                        map = registry.changed.wait(map).map_err(|_| {
                            MmkvError::Native("storage registry lock poisoned".into())
                        })?;
                    }
                    None => {
                        map.insert(registry_key.clone(), RegistrySlot::Opening);
                        break;
                    }
                }
            }
        }

        let mut open_guard = OpenGuard {
            registry,
            key: registry_key.clone(),
            committed: false,
        };

        let (has_key, key_bytes, aes256) = match &crypt {
            Some(spec) => (true, spec.key.as_slice(), spec.aes256),
            None => (false, &[][..], false),
        };
        let handle = ffi::open_handle(root_str, &id, has_key, key_bytes, aes256)
            .map_err(|err| MmkvError::Native(err.to_string()))?;
        if !handle.as_ref().is_some_and(ffi::MmkvInstance::is_valid) {
            return Err(MmkvError::Native("MMKV returned an invalid handle".into()));
        }

        let inner = Arc::new(StoreInner {
            registry_key: registry_key.clone(),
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
            map.insert(
                registry_key,
                RegistrySlot::Open {
                    inner: Arc::clone(&inner),
                    open_handles: 1,
                },
            );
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
        if !root_ref.exists() {
            return Ok(false);
        }
        let root = root_ref
            .canonicalize()
            .map_err(|err| MmkvError::Io(err.to_string()))?;
        let root_str = root
            .to_str()
            .ok_or_else(|| MmkvError::InvalidArgument("storage root path is not UTF-8".into()))?;

        let key = canonical_store_key(&root, &id)?;
        let registry = store_registry();
        {
            let mut map = registry
                .entries
                .lock()
                .map_err(|_| MmkvError::Native("storage registry lock poisoned".into()))?;
            loop {
                match map.get(&key) {
                    Some(RegistrySlot::Open { .. }) => {
                        return Err(MmkvError::Busy(format!(
                            "storage '{id}' is still open; close all handles before deleting"
                        )));
                    }
                    Some(
                        RegistrySlot::Opening | RegistrySlot::Closing | RegistrySlot::Deleting,
                    ) => {
                        map = registry.changed.wait(map).map_err(|_| {
                            MmkvError::Native("storage registry lock poisoned".into())
                        })?;
                    }
                    None => {
                        map.insert(key.clone(), RegistrySlot::Deleting);
                        break;
                    }
                }
            }
        }
        let _delete_guard = DeleteGuard { registry, key };
        Ok(ffi::remove_storage(root_str, &id))
    }
}

fn prepare_root(root_dir: &Path) -> Result<PathBuf, MmkvError> {
    fs::create_dir_all(root_dir).map_err(|err| MmkvError::Io(err.to_string()))?;
    root_dir
        .canonicalize()
        .map_err(|err| MmkvError::Io(err.to_string()))
}

fn normalize_id(id: Option<&str>) -> Result<String, MmkvError> {
    let raw = id.unwrap_or(DEFAULT_STORE_ID);
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.contains(['/', '\\', '\0'])
        || raw.contains("..")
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
}
