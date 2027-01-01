//! MMKV key-value storage handle and error types.

use std::fmt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use impasto::{Bytes, ImpastoError, ImpastoType};
use mmkv_sys::{MmkvError, MmkvStore, StoreConfig};
use tempfile::TempDir;
use zeroize::Zeroizing;

/// Errors surfaced by `@impasto/storage`.
#[derive(Debug, ImpastoError)]
#[impasto(
    scope = "storage",
    codes("host-unavailable", "invalid-argument", "not-found", "cancelled"),
    fallback = "platform"
)]
pub enum StorageError {
    #[impasto(transparent)]
    Native(impasto::os::NativePluginError),
    Custom(&'static str, String),
}

impl StorageError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self::Custom(code, message.into())
    }

    pub(crate) fn closed() -> Self {
        Self::new("closed", "Storage handle is closed")
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid-argument", message)
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Native(error) => out.write_str(&error.message),
            Self::Custom(_, message) => out.write_str(message),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<MmkvError> for StorageError {
    fn from(error: MmkvError) -> Self {
        let code = match error {
            MmkvError::InvalidArgument(_) => "invalid-argument",
            MmkvError::Busy(_) => "busy",
            MmkvError::Closed => "closed",
            MmkvError::Io(_) => "io",
            MmkvError::CryptKeyInvalid(_) => "crypt",
            MmkvError::Native(_) => "platform",
        };
        Self::new(code, error.to_string())
    }
}

/// Options for opening an MMKV storage instance.
#[derive(Clone, Debug, Default, ImpastoType)]
pub struct OpenStorageOptions {
    pub id: Option<String>,
    pub encryption_key: Option<Bytes>,
    pub aes256: Option<bool>,
}

use crate::coordinator::SecureScopeLease;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyPolicy {
    Unmanaged,
    Managed,
}

/// Resource handle backed by an MMKV instance.
#[impasto::object]
pub struct StorageHandle {
    closed: AtomicBool,
    key_policy: KeyPolicy,
    // Drop the MMKV handle before releasing its scope lease or removing any test TempDir.
    store: Mutex<Option<MmkvStore>>,
    _scope_lease: Option<SecureScopeLease>,
    _temp_dir: Option<TempDir>,
}

impl StorageHandle {
    pub(crate) fn open_in(
        root: &Path,
        options: Option<OpenStorageOptions>,
    ) -> Result<Self, StorageError> {
        let config = store_config(options);
        Self::open_with_config(root, config)
    }

    pub(crate) fn open_with_config(root: &Path, config: StoreConfig) -> Result<Self, StorageError> {
        let store = MmkvStore::open(root, config)?;
        Ok(Self {
            closed: AtomicBool::new(false),
            key_policy: KeyPolicy::Unmanaged,
            store: Mutex::new(Some(store)),
            _scope_lease: None,
            _temp_dir: None,
        })
    }

    pub(crate) fn open_secure_with_config(
        root: &Path,
        config: StoreConfig,
        scope_lease: SecureScopeLease,
    ) -> Result<Self, StorageError> {
        if config
            .encryption_key
            .as_ref()
            .is_none_or(|bytes| bytes.is_empty())
        {
            return Err(StorageError::new(
                "crypt",
                "managed secure storage requires a non-empty encryption key",
            ));
        }
        let store = MmkvStore::open(root, config)?;
        Ok(Self {
            closed: AtomicBool::new(false),
            key_policy: KeyPolicy::Managed,
            store: Mutex::new(Some(store)),
            _scope_lease: Some(scope_lease),
            _temp_dir: None,
        })
    }

    pub(crate) fn open_temp(
        id: Option<String>,
        encryption_key: Option<Bytes>,
        aes256: Option<bool>,
    ) -> Result<Self, StorageError> {
        let temp_dir =
            tempfile::tempdir().map_err(|err| StorageError::new("io", err.to_string()))?;
        let config = StoreConfig {
            id,
            encryption_key: encryption_key.map(|bytes| Zeroizing::new(bytes.0)),
            aes256: aes256.unwrap_or(false),
        };
        let store = MmkvStore::open(temp_dir.path(), config)?;
        Ok(Self {
            closed: AtomicBool::new(false),
            key_policy: KeyPolicy::Unmanaged,
            store: Mutex::new(Some(store)),
            _scope_lease: None,
            _temp_dir: Some(temp_dir),
        })
    }

    fn store(&self) -> Result<MmkvStore, StorageError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(StorageError::closed());
        }
        let guard = self
            .store
            .lock()
            .map_err(|_| StorageError::new("platform", "storage handle lock poisoned"))?;
        guard.clone().ok_or_else(StorageError::closed)
    }
}

fn store_config(options: Option<OpenStorageOptions>) -> StoreConfig {
    let options = options.unwrap_or_default();
    StoreConfig {
        id: options.id,
        encryption_key: options.encryption_key.map(|bytes| Zeroizing::new(bytes.0)),
        aes256: options.aes256.unwrap_or(false),
    }
}

fn to_u64(value: usize) -> Result<u64, StorageError> {
    u64::try_from(value)
        .map_err(|_| StorageError::new("platform", "storage metric exceeds u64 range"))
}

#[impasto::export]
impl StorageHandle {
    pub fn get_string(&self, key: &str) -> Result<Option<String>, StorageError> {
        Ok(self.store()?.get_string(key)?)
    }

    pub fn set_string(&self, key: &str, value: &str) -> Result<bool, StorageError> {
        Ok(self.store()?.set_string(key, value)?)
    }

    pub fn get_number(&self, key: &str) -> Result<Option<f64>, StorageError> {
        Ok(self.store()?.get_number(key)?)
    }

    pub fn set_number(&self, key: &str, value: f64) -> Result<bool, StorageError> {
        Ok(self.store()?.set_number(key, value)?)
    }

    pub fn get_bool(&self, key: &str) -> Result<Option<bool>, StorageError> {
        Ok(self.store()?.get_bool(key)?)
    }

    pub fn set_bool(&self, key: &str, value: bool) -> Result<bool, StorageError> {
        Ok(self.store()?.set_bool(key, value)?)
    }

    pub fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, StorageError> {
        Ok(self.store()?.get_bytes(key)?.map(Bytes))
    }

    pub fn set_bytes(&self, key: &str, value: Bytes) -> Result<bool, StorageError> {
        Ok(self.store()?.set_bytes(key, &value.0)?)
    }

    pub fn contains(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.store()?.contains(key)?)
    }

    pub fn get_all_keys(&self) -> Result<Vec<String>, StorageError> {
        Ok(self.store()?.all_keys()?)
    }

    pub fn count(&self) -> Result<u64, StorageError> {
        to_u64(self.store()?.count()?)
    }

    pub fn total_size(&self) -> Result<u64, StorageError> {
        to_u64(self.store()?.total_size()?)
    }

    pub fn actual_size(&self) -> Result<u64, StorageError> {
        to_u64(self.store()?.actual_size()?)
    }

    pub fn remove(&self, key: &str) -> Result<bool, StorageError> {
        Ok(self.store()?.remove(key)?)
    }

    pub fn remove_keys(&self, keys: Vec<String>) -> Result<bool, StorageError> {
        Ok(self.store()?.remove_keys(&keys)?)
    }

    pub fn clear_all(&self) -> Result<(), StorageError> {
        Ok(self.store()?.clear_all()?)
    }

    pub fn trim(&self) -> Result<(), StorageError> {
        Ok(self.store()?.trim()?)
    }

    pub fn sync_store(&self) -> Result<(), StorageError> {
        Ok(self.store()?.sync()?)
    }

    pub fn re_key(
        &self,
        encryption_key: Option<Bytes>,
        aes256: Option<bool>,
    ) -> Result<bool, StorageError> {
        if self.key_policy == KeyPolicy::Managed {
            return Err(StorageError::invalid(
                "managed secure storage handles do not allow re-keying or plaintext rewrite",
            ));
        }
        let key_bytes = encryption_key.map(|bytes| Zeroizing::new(bytes.0));
        Ok(self.store()?.re_key(
            key_bytes.as_deref().map(Vec::as_slice),
            aes256.unwrap_or(false),
        )?)
    }

    pub fn close_store(&self) -> Result<(), StorageError> {
        self.closed.store(true, Ordering::Release);
        let mut guard = self
            .store
            .lock()
            .map_err(|_| StorageError::new("platform", "storage handle lock poisoned"))?;
        drop(guard.take());
        Ok(())
    }

    #[impasto::method(blocking)]
    pub fn get_string_async(&self, key: String) -> Result<Option<String>, StorageError> {
        self.get_string(&key)
    }

    #[impasto::method(blocking)]
    pub fn set_string_async(&self, key: String, value: String) -> Result<bool, StorageError> {
        self.set_string(&key, &value)
    }

    #[impasto::method(blocking)]
    pub fn get_bytes_async(&self, key: String) -> Result<Option<Bytes>, StorageError> {
        self.get_bytes(&key)
    }

    #[impasto::method(blocking)]
    pub fn set_bytes_async(&self, key: String, value: Bytes) -> Result<bool, StorageError> {
        self.set_bytes(&key, value)
    }

    #[impasto::method(blocking)]
    pub fn remove_async(&self, key: String) -> Result<bool, StorageError> {
        self.remove(&key)
    }

    #[impasto::method(blocking)]
    pub fn multi_get(
        &self,
        keys: Vec<String>,
    ) -> Result<Vec<(String, Option<String>)>, StorageError> {
        let store = self.store()?;
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            let value = store.get_string(&key)?;
            out.push((key, value));
        }
        Ok(out)
    }

    #[impasto::method(blocking)]
    pub fn multi_set(&self, entries: Vec<(String, String)>) -> Result<(), StorageError> {
        let store = self.store()?;
        for (key, value) in entries {
            if !store.set_string(&key, &value)? {
                return Err(StorageError::new("io", "failed to write entry to storage"));
            }
        }
        Ok(())
    }

    #[impasto::method(blocking)]
    pub fn multi_remove(&self, keys: Vec<String>) -> Result<(), StorageError> {
        self.store()?.remove_keys(&keys)?;
        Ok(())
    }

    #[impasto::method(blocking)]
    pub fn get_all_keys_async(&self) -> Result<Vec<String>, StorageError> {
        self.get_all_keys()
    }

    #[impasto::method(blocking)]
    pub fn clear_all_async(&self) -> Result<(), StorageError> {
        self.clear_all()
    }

    #[impasto::method(blocking)]
    pub fn trim_async(&self) -> Result<(), StorageError> {
        self.trim()
    }

    #[impasto::method(blocking)]
    pub fn sync_async(&self) -> Result<(), StorageError> {
        self.sync_store()
    }

    #[impasto::method(blocking)]
    pub fn re_key_async(
        &self,
        encryption_key: Option<Bytes>,
        aes256: Option<bool>,
    ) -> Result<bool, StorageError> {
        self.re_key(encryption_key, aes256)
    }
}
