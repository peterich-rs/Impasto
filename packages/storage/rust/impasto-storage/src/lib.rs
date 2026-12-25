//! High-performance sync/async MMKV storage and platform secure storage.

mod kv;
mod secure;

use std::path::{Path, PathBuf};

use impasto::os::NativePlugin;
use impasto::{Bytes, PluginContext, PluginInitError, PluginRegistrar, Runtime};
use mmkv_sys::{MmkvStore, StoreConfig};

pub use kv::{OpenStorageOptions, StorageError, StorageHandle};
pub use secure::{OpenSecureStorageOptions, SecureAccessible, SecureOptions, SecureWriteOptions};

#[impasto::module(
    name = "Storage",
    specifier = "@impasto/storage/native",
    init = init
)]
struct StoragePlugin {
    root: Option<PathBuf>,
    secure_root: Option<PathBuf>,
    platform: NativePlugin,
    runtime: Runtime,
}

impl StoragePlugin {
    fn init(ctx: &PluginContext) -> Result<Self, PluginInitError> {
        let data_dir = ctx.paths().data_dir().ok().map(Path::to_path_buf);
        Ok(Self {
            root: data_dir.as_deref().map(|dir| dir.join("mmkv")),
            secure_root: data_dir.as_deref().map(|dir| dir.join("mmkv-secure")),
            platform: NativePlugin::new(ctx, "@impasto/storage"),
            runtime: ctx.runtime().clone(),
        })
    }

    fn root(&self) -> Result<&Path, StorageError> {
        self.root
            .as_deref()
            .ok_or_else(|| StorageError::new("io", "the application data directory is unavailable"))
    }

    fn secure_root(&self) -> Result<&Path, StorageError> {
        self.secure_root
            .as_deref()
            .ok_or_else(|| StorageError::new("io", "the application data directory is unavailable"))
    }
}

#[impasto::export]
impl StoragePlugin {
    #[impasto::method(resource)]
    pub fn open_storage(
        &self,
        options: Option<OpenStorageOptions>,
    ) -> Result<StorageHandle, StorageError> {
        StorageHandle::open_in(self.root()?, options)
    }

    #[impasto::method(resource)]
    pub async fn open_secure_storage(
        &self,
        options: Option<OpenSecureStorageOptions>,
    ) -> Result<StorageHandle, StorageError> {
        let options = options.unwrap_or_default();
        let id = secure::normalize_store_id(options.id.as_deref())?;
        let secure_root = self.secure_root()?.to_path_buf();
        let key = secure::get_or_create_master_key(&self.platform, &id, &options).await?;
        let config = StoreConfig {
            id: Some(id),
            encryption_key: Some(key),
            aes256: true,
        };
        self.runtime
            .spawn_blocking(move || StorageHandle::open_with_config(&secure_root, config))
            .await
            .map_err(|err| StorageError::new("platform", err.to_string()))?
    }

    #[impasto::method(resource)]
    pub fn open_test_storage(
        &self,
        id: Option<String>,
        encryption_key: Option<Bytes>,
        aes256: Option<bool>,
    ) -> Result<StorageHandle, StorageError> {
        StorageHandle::open_temp(id, encryption_key, aes256)
    }

    pub fn delete_storage(&self, id: &str) -> Result<bool, StorageError> {
        Ok(MmkvStore::remove_storage(self.root()?, id)?)
    }

    pub async fn delete_secure_storage(
        &self,
        id: String,
        options: Option<SecureOptions>,
    ) -> Result<bool, StorageError> {
        let id = secure::normalize_store_id(Some(&id))?;
        let secure_root = self.secure_root()?.to_path_buf();
        let removed = MmkvStore::remove_storage(&secure_root, &id)?;
        secure::delete_master_key(&self.platform, &id, options).await?;
        Ok(removed)
    }

    pub fn is_secure_host_available(&self) -> bool {
        self.platform.is_hosted()
    }

    pub async fn secure_get(
        &self,
        key: String,
        options: Option<SecureOptions>,
    ) -> Result<Option<String>, StorageError> {
        secure::get(&self.platform, key, options).await
    }

    pub async fn secure_set(
        &self,
        key: String,
        value: String,
        options: Option<SecureWriteOptions>,
    ) -> Result<(), StorageError> {
        secure::set(&self.platform, key, value, options).await
    }

    pub async fn secure_remove(
        &self,
        key: String,
        options: Option<SecureOptions>,
    ) -> Result<(), StorageError> {
        secure::remove(&self.platform, key, options).await
    }

    pub async fn secure_contains(
        &self,
        key: String,
        options: Option<SecureOptions>,
    ) -> Result<bool, StorageError> {
        secure::contains(&self.platform, key, options).await
    }

    pub async fn secure_clear(&self, options: Option<SecureOptions>) -> Result<(), StorageError> {
        secure::clear(&self.platform, options).await
    }
}

/// Registers `@impasto/storage` native exports into an application registry.
pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(StoragePlugin::plugin());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_handle_sync_async_and_delete_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let handle = StorageHandle::open_in(
            dir.path(),
            Some(OpenStorageOptions {
                id: Some("app".into()),
                encryption_key: None,
                aes256: None,
            }),
        )
        .unwrap();

        assert!(handle.set_string("token", "abc").unwrap());
        assert_eq!(handle.get_string("token").unwrap().as_deref(), Some("abc"));
        assert!(handle.set_number("count", 42.5).unwrap());
        assert_eq!(handle.get_number("count").unwrap(), Some(42.5));
        assert!(handle.set_bool("ready", true).unwrap());
        assert_eq!(handle.get_bool("ready").unwrap(), Some(true));
        assert!(handle.set_bytes("bin", Bytes(vec![1, 2, 3])).unwrap());
        assert_eq!(handle.get_bytes("bin").unwrap(), Some(Bytes(vec![1, 2, 3])));

        handle
            .multi_set(vec![("k1".into(), "v1".into()), ("k2".into(), "v2".into())])
            .unwrap();
        assert_eq!(
            handle
                .multi_get(vec!["k1".into(), "missing".into(), "k2".into()])
                .unwrap(),
            vec![
                ("k1".into(), Some("v1".into())),
                ("missing".into(), None),
                ("k2".into(), Some("v2".into())),
            ]
        );

        assert!(MmkvStore::remove_storage(dir.path(), "app").is_err());
        handle.close_store().unwrap();
        assert!(matches!(
            handle.get_string("token"),
            Err(StorageError { code: "closed", .. })
        ));
        assert!(MmkvStore::remove_storage(dir.path(), "app").unwrap());
    }

    #[test]
    fn validates_secure_ids_and_master_keys() {
        assert_eq!(
            secure::normalize_store_id(None).unwrap(),
            secure::DEFAULT_SECURE_STORE_ID
        );
        assert_eq!(secure::normalize_store_id(Some("vault")).unwrap(), "vault");
        for bad in ["", ".", "..", "a/b", "a\\b", "a..b"] {
            assert!(matches!(
                secure::normalize_store_id(Some(bad)),
                Err(StorageError {
                    code: "invalid-argument",
                    ..
                })
            ));
        }

        let hex = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let decoded = secure::decode_hex_key(hex, 32).unwrap();
        assert_eq!(decoded.len(), 32);
        assert_eq!(decoded[0], 0);
        assert_eq!(decoded[31], 31);

        assert!(matches!(
            secure::decode_hex_key("abcd", 32),
            Err(StorageError { code: "crypt", .. })
        ));
        assert!(matches!(
            secure::decode_hex_key(&"zz".repeat(32), 32),
            Err(StorageError { code: "crypt", .. })
        ));
    }

    #[test]
    fn encrypted_storage_handle_round_trips_and_separates_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let key = Bytes(vec![0x5a; 32]);
        let secure_handle = StorageHandle::open_in(
            dir.path(),
            Some(OpenStorageOptions {
                id: Some("vault".into()),
                encryption_key: Some(key.clone()),
                aes256: Some(true),
            }),
        )
        .unwrap();
        assert!(secure_handle.set_string("pin", "9527").unwrap());
        secure_handle.sync_store().unwrap();
        secure_handle.close_store().unwrap();

        let reopened = StorageHandle::open_in(
            dir.path(),
            Some(OpenStorageOptions {
                id: Some("vault".into()),
                encryption_key: Some(key),
                aes256: Some(true),
            }),
        )
        .unwrap();
        assert_eq!(reopened.get_string("pin").unwrap().as_deref(), Some("9527"));
        reopened.close_store().unwrap();
    }
}
