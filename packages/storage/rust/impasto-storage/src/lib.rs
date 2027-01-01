//! High-performance sync/async MMKV storage and platform secure storage.

mod coordinator;
mod kv;
mod secure;

use std::path::{Path, PathBuf};

use impasto::os::NativePlugin;
use impasto::{Bytes, PluginContext, PluginInitError, PluginRegistrar, Runtime};
use mmkv_sys::MmkvStore;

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
        let scope = secure::KeyScope::from_options(
            options.service.as_deref(),
            options.access_group.as_deref(),
        )?;
        let secure_root = self.secure_root()?.to_path_buf();
        let platform = self.platform.clone();
        let runtime = self.runtime.clone();
        coordinator::open_secure_coordinated(
            secure_root,
            id.clone(),
            scope,
            move || async move { secure::get_or_create_master_key(&platform, &id, &options).await },
            move |root, config, lease| async move {
                runtime
                    .spawn_blocking(move || {
                        StorageHandle::open_secure_with_config(&root, config, lease)
                    })
                    .await
                    .map_err(|err| StorageError::new("platform", err.to_string()))?
            },
        )
        .await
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
        let scope = match options.as_ref() {
            Some(opts) => secure::KeyScope::from_options(
                opts.service.as_deref(),
                opts.access_group.as_deref(),
            )?,
            None => secure::KeyScope::default(),
        };
        let secure_root = self.secure_root()?.to_path_buf();
        let platform = self.platform.clone();
        let runtime = self.runtime.clone();
        let id_for_delete = id.clone();
        coordinator::delete_secure_coordinated(
            secure_root,
            id,
            scope,
            move |root, store_id| async move {
                runtime
                    .spawn_blocking(move || coordinator::remove_mmkv_storage(&root, &store_id))
                    .await
                    .map_err(|err| StorageError::new("platform", err.to_string()))?
            },
            move || async move {
                secure::delete_master_key(&platform, &id_for_delete, options).await
            },
        )
        .await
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
    use impasto::ImpastoError as _;
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake, Waker};
    use std::thread;
    use zeroize::Zeroizing;

    struct ThreadWake(thread::Thread);

    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => thread::park(),
            }
        }
    }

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
        assert_eq!(handle.get_string("token").unwrap_err().code(), "closed");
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
            assert_eq!(
                secure::normalize_store_id(Some(bad)).unwrap_err().code(),
                "invalid-argument"
            );
        }

        let hex = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let decoded = secure::decode_hex_key(hex, 32).unwrap();
        assert_eq!(decoded.len(), 32);
        assert_eq!(decoded[0], 0);
        assert_eq!(decoded[31], 31);

        assert_eq!(
            secure::decode_hex_key("abcd", 32).unwrap_err().code(),
            "crypt"
        );
        assert_eq!(
            secure::decode_hex_key(&"zz".repeat(32), 32)
                .unwrap_err()
                .code(),
            "crypt"
        );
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

    #[test]
    fn managed_handle_rejects_rekey_and_empty_key_plaintext_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let master = Zeroizing::new(vec![0x3c; 32]);
        let scope = secure::KeyScope::from_options(Some("svc.app"), Some("group.app")).unwrap();

        let handle = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "managed-rekey".into(),
            scope,
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |root, config, lease| async move {
                StorageHandle::open_secure_with_config(&root, config, lease)
            },
        ))
        .unwrap();

        assert!(handle.set_string("token", "secret").unwrap());
        // Plain re-key, empty-key rewrite, and None plaintext rewrite are all denied in Rust.
        assert_eq!(
            handle
                .re_key(Some(Bytes(vec![0x77; 32])), Some(true))
                .unwrap_err()
                .code(),
            "invalid-argument"
        );
        assert_eq!(
            handle
                .re_key(Some(Bytes(Vec::new())), Some(true))
                .unwrap_err()
                .code(),
            "invalid-argument"
        );
        assert_eq!(
            handle.re_key(None, Some(false)).unwrap_err().code(),
            "invalid-argument"
        );
        assert_eq!(
            handle.re_key_async(None, None).unwrap_err().code(),
            "invalid-argument"
        );
        assert_eq!(
            handle.get_string("token").unwrap().as_deref(),
            Some("secret")
        );
        drop(handle);

        // Unmanaged handles also reject empty-byte keys instead of rewriting plaintext.
        let unmanaged = StorageHandle::open_in(
            dir.path(),
            Some(OpenStorageOptions {
                id: Some("unmanaged-empty".into()),
                encryption_key: Some(Bytes(vec![0x44; 32])),
                aes256: Some(true),
            }),
        )
        .unwrap();
        assert_eq!(
            unmanaged
                .re_key(Some(Bytes(Vec::new())), Some(true))
                .unwrap_err()
                .code(),
            "crypt"
        );
        unmanaged.close_store().unwrap();
    }

    #[test]
    fn delete_returning_false_never_deletes_key_and_scope_persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let delete_calls = Arc::new(AtomicUsize::new(0));
        let scope_a = secure::KeyScope::from_options(Some("svc.a"), Some("grp.a")).unwrap();
        let scope_b = secure::KeyScope::from_options(Some("svc.b"), Some("grp.a")).unwrap();
        let master = Zeroizing::new(vec![0x2a; 32]);

        let calls_missing = Arc::clone(&delete_calls);
        let removed_missing = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "absent".into(),
            scope_a.clone(),
            |root, id| async move { coordinator::remove_mmkv_storage(&root, &id) },
            move || async move {
                calls_missing.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap();
        assert!(!removed_missing);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);

        let opened = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "persisted".into(),
            scope_a.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |root, config, lease| async move {
                StorageHandle::open_secure_with_config(&root, config, lease)
            },
        ))
        .unwrap();
        opened.set_string("session", "alive").unwrap();
        opened.sync_store().unwrap();

        // While open, a second window with a different service/accessGroup is rejected.
        let mismatch_live = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "persisted".into(),
            scope_b.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |root, config, lease| async move {
                StorageHandle::open_secure_with_config(&root, config, lease)
            },
        ));
        assert_eq!(mismatch_live.err().unwrap().code(), "invalid-argument");

        // Close handle to simulate restart; sidecar scope must still reject mismatched scope.
        drop(opened);
        let mismatch_restart = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "persisted".into(),
            scope_b.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |root, config, lease| async move {
                StorageHandle::open_secure_with_config(&root, config, lease)
            },
        ));
        assert_eq!(mismatch_restart.err().unwrap().code(), "invalid-argument");

        // Reopen with matching scope succeeds and preserves encrypted data.
        let reopened = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "persisted".into(),
            scope_a.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |root, config, lease| async move {
                StorageHandle::open_secure_with_config(&root, config, lease)
            },
        ))
        .unwrap();
        assert_eq!(
            reopened.get_string("session").unwrap().as_deref(),
            Some("alive")
        );
        drop(reopened);

        // Delete with wrong scope is rejected without touching the key.
        let calls_wrong_scope = Arc::clone(&delete_calls);
        let bad_delete = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "persisted".into(),
            scope_b,
            |root, id| async move { coordinator::remove_mmkv_storage(&root, &id) },
            move || async move {
                calls_wrong_scope.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        assert_eq!(bad_delete.unwrap_err().code(), "invalid-argument");
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);

        // First real delete removes files and deletes key once; second returns false without deleting again.
        let calls_real = Arc::clone(&delete_calls);
        let removed_first = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "persisted".into(),
            scope_a.clone(),
            |root, id| async move { coordinator::remove_mmkv_storage(&root, &id) },
            move || async move {
                calls_real.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap();
        assert!(removed_first);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);

        let calls_second = Arc::clone(&delete_calls);
        let removed_second = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "persisted".into(),
            scope_a,
            |root, id| async move { coordinator::remove_mmkv_storage(&root, &id) },
            move || async move {
                calls_second.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap();
        assert!(!removed_second);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dual_window_concurrent_open_and_delete_serializes_full_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let scope = secure::KeyScope::from_options(Some("svc.race"), None).unwrap();
        let master = Zeroizing::new(vec![0x99; 32]);

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let delete_key_called = Arc::new(AtomicBool::new(false));
        let delete_started = Arc::new(AtomicBool::new(false));

        let open_root = root.clone();
        let open_scope = scope.clone();
        let open_key = master;
        let delete_root = root.clone();
        let delete_scope = scope.clone();
        let flag_called = Arc::clone(&delete_key_called);
        let flag_started = Arc::clone(&delete_started);

        thread::scope(|s| {
            let opener = s.spawn(move || {
                block_on(coordinator::open_secure_coordinated(
                    open_root,
                    "race-store".into(),
                    open_scope,
                    || async move {
                        entered_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        Ok(open_key)
                    },
                    |r, config, lease| async move {
                        StorageHandle::open_secure_with_config(&r, config, lease)
                    },
                ))
                .unwrap()
            });

            // Wait until Window A is inside fetch_key holding the canonical path lock.
            entered_rx.recv().unwrap();

            let deleter = s.spawn(move || {
                flag_started.store(true, Ordering::SeqCst);
                block_on(coordinator::delete_secure_coordinated(
                    delete_root,
                    "race-store".into(),
                    delete_scope,
                    |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
                    move || async move {
                        flag_called.store(true, Ordering::SeqCst);
                        Ok(())
                    },
                ))
            });

            // Allow Window B to block on the path lock, then let Window A finish opening.
            thread::sleep(std::time::Duration::from_millis(25));
            assert!(delete_started.load(Ordering::SeqCst));
            assert!(!delete_key_called.load(Ordering::SeqCst));
            release_tx.send(()).unwrap();

            let handle = opener.join().unwrap();
            let delete_res = deleter.join().unwrap();
            assert_eq!(delete_res.unwrap_err().code(), "busy");
            assert!(!delete_key_called.load(Ordering::SeqCst));

            handle.set_string("ok", "1").unwrap();
            drop(handle);
        });

        // Empty key passed to open_secure_with_config is rejected.
        let bad_open = block_on(coordinator::open_secure_coordinated(
            root.clone(),
            "empty-key-store".into(),
            scope.clone(),
            || async { Ok(Zeroizing::new(Vec::new())) },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(bad_open.err().unwrap().code(), "crypt");

        // After Window A closes, delete completes and wipes the key once.
        let flag_final = Arc::clone(&delete_key_called);
        let removed = block_on(coordinator::delete_secure_coordinated(
            root,
            "race-store".into(),
            scope,
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                flag_final.store(true, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap();
        assert!(removed);
        assert!(delete_key_called.load(Ordering::SeqCst));
    }

    #[test]
    fn open_secure_with_config_rejects_missing_or_empty_key() {
        let dir = tempfile::tempdir().unwrap();
        let res = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "no-key".into(),
            secure::KeyScope::default(),
            || async { Ok(Zeroizing::new(Vec::new())) },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(res.err().unwrap().code(), "crypt");
    }

    #[test]
    fn scope_metadata_is_isolated_from_literal_keyscope_tmp_store_name() {
        let dir = tempfile::tempdir().unwrap();
        let scope = secure::KeyScope::from_options(Some("svc.iso"), Some("grp.iso")).unwrap();
        let master = Zeroizing::new(vec![0x61; 32]);

        let decoy =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                "alpha.keyscope.tmp".into(),
                scope.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        decoy.set_string("marker", "intact").unwrap();
        decoy.sync_store().unwrap();

        let alpha =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                "alpha".into(),
                scope,
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        alpha.set_string("owner", "alpha").unwrap();
        alpha.sync_store().unwrap();

        // Opening "alpha" must never truncate or overwrite the live "alpha.keyscope.tmp" store.
        assert_eq!(
            decoy.get_string("marker").unwrap().as_deref(),
            Some("intact")
        );
        assert_eq!(alpha.get_string("owner").unwrap().as_deref(), Some("alpha"));
        assert!(dir.path().join(".impasto-keyscopes").is_dir());
        assert_eq!(
            secure::normalize_store_id(Some(".impasto-keyscopes"))
                .unwrap_err()
                .code(),
            "invalid-argument"
        );
        drop(decoy);
        drop(alpha);
    }

    #[test]
    fn delete_retry_completes_key_deletion_after_storage_already_removed() {
        let dir = tempfile::tempdir().unwrap();
        let scope = secure::KeyScope::from_options(Some("svc.retry"), None).unwrap();
        let master = Zeroizing::new(vec![0x72; 32]);
        let delete_attempts = Arc::new(AtomicUsize::new(0));

        let handle =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                "retry-store".into(),
                scope.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        handle.set_string("k", "v").unwrap();
        handle.sync_store().unwrap();
        drop(handle);

        // First delete removes MMKV files (removed=true) but fails when deleting the master key.
        let attempts_1 = Arc::clone(&delete_attempts);
        let first = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "retry-store".into(),
            scope.clone(),
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                attempts_1.fetch_add(1, Ordering::SeqCst);
                Err(StorageError::new("platform", "transient keychain failure"))
            },
        ));
        assert_eq!(first.unwrap_err().code(), "platform");
        assert_eq!(delete_attempts.load(Ordering::SeqCst), 1);

        // Retry sees removed=false from MMKV, yet persisted deleting_key state triggers key deletion.
        let reopen_blocked = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "retry-store".into(),
            scope.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(reopen_blocked.err().unwrap().code(), "busy");

        let attempts_2 = Arc::clone(&delete_attempts);
        let retry = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "retry-store".into(),
            scope.clone(),
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                attempts_2.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap();
        assert!(retry);
        assert_eq!(delete_attempts.load(Ordering::SeqCst), 2);

        // Third delete sees neither files nor scope marker and does not call delete_key again.
        let attempts_3 = Arc::clone(&delete_attempts);
        let third = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "retry-store".into(),
            scope,
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                attempts_3.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap();
        assert!(!third);
        assert_eq!(delete_attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn delete_fault_injection_never_deletes_key_when_files_persist_or_remove_fails() {
        let dir = tempfile::tempdir().unwrap();
        let scope = secure::KeyScope::from_options(Some("svc.fi"), None).unwrap();
        let master = Zeroizing::new(vec![0x51; 32]);
        let delete_calls = Arc::new(AtomicUsize::new(0));

        // (a) remove_store returning Err must never invoke delete_key.
        let handle =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                "fi-err".into(),
                scope.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        drop(handle);

        let calls_a = Arc::clone(&delete_calls);
        let res_a = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "fi-err".into(),
            scope.clone(),
            |_, _| async { Err(StorageError::new("io", "simulated unlink failure")) },
            move || async move {
                calls_a.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        assert_eq!(res_a.unwrap_err().code(), "io");
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);

        // (b) remove_store returning Ok(false) while primary or .crc remains must never invoke delete_key.
        for leftover in ["fi-leftover-primary", "fi-leftover-crc"] {
            let h = block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                leftover.into(),
                scope.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
            h.set_string("k", "v").unwrap();
            h.sync_store().unwrap();
            drop(h);

            if leftover == "fi-leftover-crc" {
                let _ = std::fs::remove_file(dir.path().join(leftover));
            }
            let calls_b = Arc::clone(&delete_calls);
            let res_b = block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                leftover.into(),
                scope.clone(),
                |_, _| async { Ok(false) },
                move || async move {
                    calls_b.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ));
            assert_eq!(res_b.unwrap_err().code(), "io");
            assert_eq!(delete_calls.load(Ordering::SeqCst), 0);
        }

        // Cleanup uses the real remover and succeeds cleanly.
        for name in ["fi-err", "fi-leftover-primary", "fi-leftover-crc"] {
            let calls_clean = Arc::clone(&delete_calls);
            let removed = block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                name.into(),
                scope.clone(),
                |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
                move || async move {
                    calls_clean.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap();
            assert!(removed);
        }
        assert_eq!(delete_calls.load(Ordering::SeqCst), 3);
    }

    #[cfg(unix)]
    #[test]
    fn secure_store_rejects_crc_suffix_and_primary_to_crc_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let scope = secure::KeyScope::from_options(Some("svc.crc"), None).unwrap();
        let master = Zeroizing::new(vec![0x88; 32]);

        for reserved in ["pair.crc", "pair.CRC", ".crc"] {
            assert_eq!(
                secure::normalize_store_id(Some(reserved))
                    .unwrap_err()
                    .code(),
                "invalid-argument"
            );
            let open_res = block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                reserved.into(),
                scope.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ));
            assert_eq!(open_res.err().unwrap().code(), "invalid-argument");
        }

        // Symlink primary -> primary.crc must be rejected before locking or deleting.
        let crc_file = dir.path().join("alias.crc");
        std::fs::write(&crc_file, b"crc").unwrap();
        std::os::unix::fs::symlink(&crc_file, dir.path().join("alias")).unwrap();
        let sym_open = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "alias".into(),
            scope.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(sym_open.err().unwrap().code(), "invalid-argument");

        let delete_called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&delete_called);
        let sym_del = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "alias".into(),
            scope,
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                flag.store(true, Ordering::SeqCst);
                Ok(())
            },
        ));
        assert_eq!(sym_del.unwrap_err().code(), "invalid-argument");
        assert!(!delete_called.load(Ordering::SeqCst));
    }

    #[cfg(unix)]
    #[test]
    fn three_phase_deletion_recovers_from_deleting_files_write_failures_and_file_reappearance() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let scope = secure::KeyScope::from_options(Some("svc.phase"), None).unwrap();
        let master = Zeroizing::new(vec![0x42; 32]);
        let delete_calls = Arc::new(AtomicUsize::new(0));
        let remove_calls = Arc::new(AtomicUsize::new(0));

        // 1. Fail persisting `deleting_files` (read-only metadata dir): remove_store & delete_key must not run.
        let id_ro = "phase-write-fail";
        let h_ro =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                id_ro.into(),
                scope.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        h_ro.set_string("keep", "yes").unwrap();
        h_ro.sync_store().unwrap();
        drop(h_ro);

        let scope_dir = dir.path().join(secure::SCOPE_METADATA_DIR);
        let orig_mode = std::fs::metadata(&scope_dir).unwrap().permissions().mode();
        std::fs::set_permissions(&scope_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let r1 = Arc::clone(&remove_calls);
        let d1 = Arc::clone(&delete_calls);
        let fail_persist_files = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            id_ro.into(),
            scope.clone(),
            move |r, id| async move {
                r1.fetch_add(1, Ordering::SeqCst);
                coordinator::remove_mmkv_storage(&r, &id)
            },
            move || async move {
                d1.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        std::fs::set_permissions(&scope_dir, std::fs::Permissions::from_mode(orig_mode)).unwrap();
        assert_eq!(fail_persist_files.unwrap_err().code(), "io");
        assert_eq!(remove_calls.load(Ordering::SeqCst), 0);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);
        assert!(dir.path().join(id_ro).exists());

        // 2. Crash/restart in `deleting_files` after files were already deleted: reopen rejected, retry finishes.
        let id_crash = "phase-deleting-files";
        let scope_file_crash = scope_dir.join(id_crash);
        std::fs::write(
            &scope_file_crash,
            "v2\nstate=deleting_files\nservice=9:svc.phase\naccessGroup=-\n",
        )
        .unwrap();
        let blocked_open = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            id_crash.into(),
            scope.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(blocked_open.err().unwrap().code(), "busy");
        let d2 = Arc::clone(&delete_calls);
        let recovered = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            id_crash.into(),
            scope.clone(),
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                d2.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ))
        .unwrap();
        assert!(recovered);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
        assert!(!scope_file_crash.exists());

        // 3. `deleting_key` retry when a new file reappears: must NOT call remove_store or delete_key!
        let id_reappear = "phase-reappear";
        let scope_file_reappear = scope_dir.join(id_reappear);
        std::fs::write(
            &scope_file_reappear,
            "v2\nstate=deleting_key\nservice=9:svc.phase\naccessGroup=-\n",
        )
        .unwrap();
        let new_primary = dir.path().join(id_reappear);
        std::fs::write(&new_primary, b"fresh-store-data").unwrap();
        let r3 = Arc::clone(&remove_calls);
        let d3 = Arc::clone(&delete_calls);
        let reappear_err = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            id_reappear.into(),
            scope.clone(),
            move |r, id| async move {
                r3.fetch_add(1, Ordering::SeqCst);
                coordinator::remove_mmkv_storage(&r, &id)
            },
            move || async move {
                d3.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        assert_eq!(reappear_err.unwrap_err().code(), "io");
        assert_eq!(remove_calls.load(Ordering::SeqCst), 0);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&new_primary).unwrap(), b"fresh-store-data");
        assert!(scope_file_reappear.exists());

        // 4. Legacy standalone `beta.crc` + `beta.crc.crc` refuses delete before mutating metadata.
        let beta_crc = dir.path().join("beta.crc");
        let beta_crc_crc = dir.path().join("beta.crc.crc");
        std::fs::write(&beta_crc, b"legacy-main").unwrap();
        std::fs::write(&beta_crc_crc, b"legacy-crc").unwrap();
        let d4 = Arc::clone(&delete_calls);
        let legacy_err = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            "beta".into(),
            scope.clone(),
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                d4.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        assert_eq!(legacy_err.unwrap_err().code(), "invalid-argument");
        assert!(!scope_dir.join("beta").exists());
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&beta_crc).unwrap(), b"legacy-main");
        assert_eq!(std::fs::read(&beta_crc_crc).unwrap(), b"legacy-crc");

        // 5. Special-char colon ID persists scope under `.impasto-keyscopes/specialCharacter/<md5>`.
        let h_colon =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                "ns:vault".into(),
                scope.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        h_colon.set_string("token", "colon").unwrap();
        h_colon.sync_store().unwrap();
        drop(h_colon);
        let resolved_colon = mmkv_sys::resolve_storage_paths(dir.path(), "ns:vault").unwrap();
        assert!(resolved_colon.encoded);
        assert!(resolved_colon.primary_path.exists());
        let rel = resolved_colon
            .primary_path
            .strip_prefix(&resolved_colon.canonical_root)
            .unwrap();
        assert!(scope_dir.join(rel).is_file());
        let d5 = Arc::clone(&delete_calls);
        assert!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                "ns:vault".into(),
                scope,
                |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
                move || async move {
                    d5.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap()
        );
        assert!(!resolved_colon.primary_path.exists());
        assert!(!scope_dir.join(rel).exists());
        assert_eq!(delete_calls.load(Ordering::SeqCst), 2);

        // 6. Crash/restart in `deleting_files` while files STILL exist on disk: reopen blocked, retry removes & cleans key.
        let id_still_there = "phase-files-still-there";
        let scope_still = secure::KeyScope::from_options(Some("svc.phase"), None).unwrap();
        let h_still =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                id_still_there.into(),
                scope_still.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        h_still.set_string("a", "1").unwrap();
        h_still.sync_store().unwrap();
        drop(h_still);
        let scope_file_still = scope_dir.join(id_still_there);
        std::fs::write(
            &scope_file_still,
            "v2\nstate=deleting_files\nservice=9:svc.phase\naccessGroup=-\n",
        )
        .unwrap();
        assert_eq!(
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                id_still_there.into(),
                scope_still.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .err()
            .unwrap()
            .code(),
            "busy"
        );
        // Simulate write failure when transitioning deleting_files -> deleting_key after files are removed.
        let scope_dir_hook = scope_dir.clone();
        let d6 = Arc::clone(&delete_calls);
        let fail_persist_key = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            id_still_there.into(),
            scope_still.clone(),
            move |r, id| async move {
                let removed = coordinator::remove_mmkv_storage(&r, &id)?;
                assert!(removed);
                std::fs::set_permissions(&scope_dir_hook, std::fs::Permissions::from_mode(0o555))
                    .unwrap();
                Ok(removed)
            },
            move || async move {
                d6.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        std::fs::set_permissions(&scope_dir, std::fs::Permissions::from_mode(orig_mode)).unwrap();
        assert_eq!(fail_persist_key.unwrap_err().code(), "io");
        assert_eq!(delete_calls.load(Ordering::SeqCst), 2);
        assert!(
            std::fs::read_to_string(&scope_file_still)
                .unwrap()
                .contains("state=deleting_files")
        );
        assert!(!dir.path().join(id_still_there).exists());
        // Retry finishes key deletion and removes metadata.
        let d7 = Arc::clone(&delete_calls);
        assert!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                id_still_there.into(),
                scope_still,
                |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
                move || async move {
                    d7.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap()
        );
        assert_eq!(delete_calls.load(Ordering::SeqCst), 3);
        assert!(!scope_file_still.exists());

        // 7. `deleting_key` retry when only a `.crc` file reappears must also abort without calling remove_store.
        let id_crc_reappear = "phase-crc-reappear";
        let scope_file_crc = scope_dir.join(id_crc_reappear);
        let scope_crc = secure::KeyScope::from_options(Some("svc.phase"), None).unwrap();
        std::fs::write(
            &scope_file_crc,
            "v2\nstate=deleting_key\nservice=9:svc.phase\naccessGroup=-\n",
        )
        .unwrap();
        let new_crc = dir.path().join(format!("{id_crc_reappear}.crc"));
        std::fs::write(&new_crc, b"fresh-crc").unwrap();
        let r8 = Arc::clone(&remove_calls);
        let d8 = Arc::clone(&delete_calls);
        let crc_reappear_err = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            id_crc_reappear.into(),
            scope_crc,
            move |r, id| async move {
                r8.fetch_add(1, Ordering::SeqCst);
                coordinator::remove_mmkv_storage(&r, &id)
            },
            move || async move {
                d8.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        assert_eq!(crc_reappear_err.unwrap_err().code(), "io");
        assert_eq!(remove_calls.load(Ordering::SeqCst), 0);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 3);
        assert_eq!(std::fs::read(&new_crc).unwrap(), b"fresh-crc");
    }

    #[test]
    fn direct_keychain_apis_reject_reserved_master_key_namespaces() {
        let ctx = PluginContext::new_unhosted(
            Runtime::default(),
            impasto::AppPaths::new(None, None, None),
            |_| false,
        );
        let platform = NativePlugin::new(&ctx, "@impasto/storage");

        for reserved in [
            ".mmkv-keys",
            "dev.impasto.app.mmkv-keys",
            "DEV.IMPASTO.APP.MMKV-KEYS",
            "dev.impasto.app.mmkv-keys ",
            "impasto.mmkv-keys.v2.dev.impasto.app",
            "IMPASTO.MMKV-KEYS.V2.dev.impasto.app",
        ] {
            let opts = || {
                Some(SecureOptions {
                    service: Some(reserved.into()),
                    access_group: None,
                })
            };
            let write_opts = || {
                Some(SecureWriteOptions {
                    service: Some(reserved.into()),
                    access_group: None,
                    accessible: None,
                })
            };
            assert_eq!(
                block_on(secure::get(&platform, "k".into(), opts()))
                    .unwrap_err()
                    .code(),
                "invalid-argument",
                "get must reject {reserved}"
            );
            assert_eq!(
                block_on(secure::set(&platform, "k".into(), "v".into(), write_opts()))
                    .unwrap_err()
                    .code(),
                "invalid-argument",
                "set must reject {reserved}"
            );
            assert_eq!(
                block_on(secure::remove(&platform, "k".into(), opts()))
                    .unwrap_err()
                    .code(),
                "invalid-argument",
                "remove must reject {reserved}"
            );
            assert_eq!(
                block_on(secure::contains(&platform, "k".into(), opts()))
                    .unwrap_err()
                    .code(),
                "invalid-argument",
                "contains must reject {reserved}"
            );
            assert_eq!(
                block_on(secure::clear(&platform, opts()))
                    .unwrap_err()
                    .code(),
                "invalid-argument",
                "clear must reject {reserved}"
            );
        }

        assert!(!secure::is_reserved_master_key_service("com.example.app"));
        assert!(!secure::is_reserved_master_key_service("com.example.keys"));
    }

    #[cfg(unix)]
    #[test]
    fn legacy_and_new_metadata_paths_are_both_enforced_and_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let scope_dir = dir.path().join(secure::SCOPE_METADATA_DIR);
        std::fs::create_dir_all(&scope_dir).unwrap();
        let id = "ns:vault";
        let resolved = mmkv_sys::resolve_storage_paths(dir.path(), id).unwrap();
        assert!(resolved.encoded);
        let rel = resolved
            .primary_path
            .strip_prefix(&resolved.canonical_root)
            .unwrap();
        let new_meta = scope_dir.join(rel);
        let legacy_meta = scope_dir.join(id);
        let scope_a = secure::KeyScope::from_options(Some("svc.legacy"), None).unwrap();
        let scope_b = secure::KeyScope::from_options(Some("svc.other"), None).unwrap();
        let master = Zeroizing::new(vec![0x5a; 32]);

        let seed_store = |root: &Path, id: &str| {
            let store = MmkvStore::open(
                root,
                mmkv_sys::StoreConfig {
                    id: Some(id.into()),
                    encryption_key: Some(master.clone()),
                    aes256: true,
                },
            )
            .unwrap();
            store.set_string("k", "legacy-val").unwrap();
            store.sync().unwrap();
        };

        // 1. Legacy v1 metadata enforces service scope on open/delete and cleans up on delete.
        seed_store(dir.path(), id);
        std::fs::write(&legacy_meta, "v1\nservice=10:svc.legacy\naccessGroup=-\n").unwrap();
        assert!(!new_meta.exists());

        let wrong_open = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            id.into(),
            scope_b.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(wrong_open.err().unwrap().code(), "invalid-argument");

        let ok_open =
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                id.into(),
                scope_a.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .unwrap();
        assert_eq!(
            ok_open.get_string("k").unwrap().as_deref(),
            Some("legacy-val")
        );
        assert!(!new_meta.exists());
        drop(ok_open);

        let delete_calls = Arc::new(AtomicUsize::new(0));
        let d_wrong = Arc::clone(&delete_calls);
        let wrong_del = block_on(coordinator::delete_secure_coordinated(
            dir.path().to_path_buf(),
            id.into(),
            scope_b,
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            move || async move {
                d_wrong.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        ));
        assert_eq!(wrong_del.unwrap_err().code(), "invalid-argument");
        assert_eq!(delete_calls.load(Ordering::SeqCst), 0);
        assert!(legacy_meta.exists());

        let d_v1 = Arc::clone(&delete_calls);
        assert!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                id.into(),
                scope_a.clone(),
                |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
                move || async move {
                    d_v1.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap()
        );
        assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
        assert!(!resolved.primary_path.exists());
        assert!(!legacy_meta.exists());
        assert!(!new_meta.exists());

        // 2. Legacy v2 deleting_key blocks reopen and recovers without calling remove_store.
        std::fs::write(
            &legacy_meta,
            "v2\nstate=deleting_key\nservice=10:svc.legacy\naccessGroup=-\n",
        )
        .unwrap();
        let blocked = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            id.into(),
            scope_a.clone(),
            || {
                let key = master.clone();
                async move { Ok(key) }
            },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(blocked.err().unwrap().code(), "busy");
        let remove_calls = Arc::new(AtomicUsize::new(0));
        let r_dk = Arc::clone(&remove_calls);
        let d_dk = Arc::clone(&delete_calls);
        assert!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                id.into(),
                scope_a.clone(),
                move |r, id| async move {
                    r_dk.fetch_add(1, Ordering::SeqCst);
                    coordinator::remove_mmkv_storage(&r, &id)
                },
                move || async move {
                    d_dk.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap()
        );
        assert_eq!(remove_calls.load(Ordering::SeqCst), 0);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 2);
        assert!(!legacy_meta.exists());

        // 3. Conflicting new vs legacy metadata rejects both open and delete.
        seed_store(dir.path(), id);
        std::fs::create_dir_all(new_meta.parent().unwrap()).unwrap();
        std::fs::write(
            &new_meta,
            "v2\nstate=active\nservice=10:svc.legacy\naccessGroup=-\n",
        )
        .unwrap();
        std::fs::write(
            &legacy_meta,
            "v2\nstate=deleting_key\nservice=10:svc.legacy\naccessGroup=-\n",
        )
        .unwrap();
        assert_eq!(
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                id.into(),
                scope_a.clone(),
                || {
                    let key = master.clone();
                    async move { Ok(key) }
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .err()
            .unwrap()
            .code(),
            "invalid-argument"
        );
        let r_conf = Arc::clone(&remove_calls);
        let d_conf = Arc::clone(&delete_calls);
        assert_eq!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                id.into(),
                scope_a.clone(),
                move |r, id| async move {
                    r_conf.fetch_add(1, Ordering::SeqCst);
                    coordinator::remove_mmkv_storage(&r, &id)
                },
                move || async move {
                    d_conf.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap_err()
            .code(),
            "invalid-argument"
        );
        assert_eq!(remove_calls.load(Ordering::SeqCst), 0);
        assert_eq!(delete_calls.load(Ordering::SeqCst), 2);

        // Matching new + legacy metadata deletes cleanly and removes BOTH markers.
        std::fs::write(
            &legacy_meta,
            "v2\nstate=active\nservice=10:svc.legacy\naccessGroup=-\n",
        )
        .unwrap();
        let d_both = Arc::clone(&delete_calls);
        assert!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                id.into(),
                scope_a,
                |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
                move || async move {
                    d_both.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap()
        );
        assert_eq!(delete_calls.load(Ordering::SeqCst), 3);
        assert!(!new_meta.exists());
        assert!(!legacy_meta.exists());
    }

    #[cfg(unix)]
    #[test]
    fn first_open_persists_before_create_rolls_back_on_abort_and_rejects_unowned_files() {
        use std::future::Future;
        use std::os::unix::fs::PermissionsExt as _;
        use std::pin::Pin;
        use std::task::{Context, Poll, Waker};

        let dir = tempfile::tempdir().unwrap();
        let scope_dir = dir.path().join(secure::SCOPE_METADATA_DIR);
        std::fs::create_dir_all(&scope_dir).unwrap();
        let scope = secure::KeyScope::from_options(Some("svc.own"), None).unwrap();
        let master = Zeroizing::new(vec![0x33; 32]);

        // 1. Failure writing initial active metadata aborts before fetch_key or open_store.
        let orig_mode = std::fs::metadata(&scope_dir).unwrap().permissions().mode();
        std::fs::set_permissions(&scope_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let fetched = Arc::new(AtomicBool::new(false));
        let opened = Arc::new(AtomicBool::new(false));
        let f1 = Arc::clone(&fetched);
        let o1 = Arc::clone(&opened);
        let meta_fail = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "meta-fail".into(),
            scope.clone(),
            move || {
                let key = master.clone();
                async move {
                    f1.store(true, Ordering::SeqCst);
                    Ok(key)
                }
            },
            move |r, config, lease| async move {
                o1.store(true, Ordering::SeqCst);
                StorageHandle::open_secure_with_config(&r, config, lease)
            },
        ));
        std::fs::set_permissions(&scope_dir, std::fs::Permissions::from_mode(orig_mode)).unwrap();
        assert_eq!(meta_fail.err().unwrap().code(), "io");
        assert!(!fetched.load(Ordering::SeqCst));
        assert!(!opened.load(Ordering::SeqCst));
        assert!(!dir.path().join("meta-fail").exists());

        // 2. Ownership marker already exists when fetch_key runs; error rolls it back when files are absent.
        let meta_fetch_err = scope_dir.join("fetch-err");
        let check_meta = meta_fetch_err.clone();
        let saw_active_in_fetch = Arc::new(AtomicBool::new(false));
        let saw_flag = Arc::clone(&saw_active_in_fetch);
        let fetch_err = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "fetch-err".into(),
            scope.clone(),
            move || async move {
                let text = std::fs::read_to_string(&check_meta).unwrap();
                assert!(text.contains("state=active"));
                saw_flag.store(true, Ordering::SeqCst);
                Err(StorageError::new("platform", "keychain denied"))
            },
            |r, config, lease| async move { StorageHandle::open_secure_with_config(&r, config, lease) },
        ));
        assert_eq!(fetch_err.err().unwrap().code(), "platform");
        assert!(saw_active_in_fetch.load(Ordering::SeqCst));
        assert!(!meta_fetch_err.exists());

        // 3. Cancellation mid-fetch rolls back metadata when store files are still absent.
        let meta_cancel = scope_dir.join("cancel-mid-fetch");
        let check_cancel = meta_cancel.clone();
        let polled_once = Arc::new(AtomicBool::new(false));
        let polled_flag = Arc::clone(&polled_once);
        struct PendingAfterCheck {
            meta: PathBuf,
            polled: Arc<AtomicBool>,
        }
        impl Future for PendingAfterCheck {
            type Output = Result<Zeroizing<Vec<u8>>, StorageError>;
            fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
                assert!(
                    self.meta.exists(),
                    "metadata must be persisted before fetch"
                );
                self.polled.store(true, Ordering::SeqCst);
                Poll::Pending
            }
        }
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        {
            let mut fut = std::pin::pin!(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                "cancel-mid-fetch".into(),
                scope.clone(),
                move || PendingAfterCheck {
                    meta: check_cancel,
                    polled: polled_flag,
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ));
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
            assert!(polled_once.load(Ordering::SeqCst));
            assert!(meta_cancel.exists());
        }
        assert!(!meta_cancel.exists());

        // 4. If open_store fails AFTER a physical file landed on disk, keep active metadata!
        let meta_partial = scope_dir.join("partial-create");
        let partial_primary = dir.path().join("partial-create");
        let partial_primary_write = partial_primary.clone();
        let partial_err = block_on(coordinator::open_secure_coordinated(
            dir.path().to_path_buf(),
            "partial-create".into(),
            scope.clone(),
            || async { Ok(Zeroizing::new(vec![0x77; 32])) },
            move |_, _, _| {
                let p = partial_primary_write;
                async move {
                    std::fs::write(p, b"landed").unwrap();
                    Err(StorageError::new("io", "simulated crash after create"))
                }
            },
        ));
        assert_eq!(partial_err.err().unwrap().code(), "io");
        assert!(partial_primary.exists());
        assert!(meta_partial.exists());

        // 5. Existing store files without ANY metadata marker refuse both open and delete.
        let unowned = dir.path().join("unowned-store");
        std::fs::write(&unowned, b"mystery-store").unwrap();
        let unowned_fetch = Arc::new(AtomicBool::new(false));
        let uf = Arc::clone(&unowned_fetch);
        assert_eq!(
            block_on(coordinator::open_secure_coordinated(
                dir.path().to_path_buf(),
                "unowned-store".into(),
                scope.clone(),
                move || async move {
                    uf.store(true, Ordering::SeqCst);
                    Ok(Zeroizing::new(vec![0x11; 32]))
                },
                |r, config, lease| async move {
                    StorageHandle::open_secure_with_config(&r, config, lease)
                },
            ))
            .err()
            .unwrap()
            .code(),
            "invalid-argument"
        );
        assert!(!unowned_fetch.load(Ordering::SeqCst));

        let unowned_remove = Arc::new(AtomicBool::new(false));
        let unowned_delete = Arc::new(AtomicBool::new(false));
        let ur = Arc::clone(&unowned_remove);
        let ud = Arc::clone(&unowned_delete);
        assert_eq!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                "unowned-store".into(),
                scope.clone(),
                move |r, id| async move {
                    ur.store(true, Ordering::SeqCst);
                    coordinator::remove_mmkv_storage(&r, &id)
                },
                move || async move {
                    ud.store(true, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .unwrap_err()
            .code(),
            "invalid-argument"
        );
        assert!(!unowned_remove.load(Ordering::SeqCst));
        assert!(!unowned_delete.load(Ordering::SeqCst));
        assert_eq!(std::fs::read(&unowned).unwrap(), b"mystery-store");

        // Only .crc present without metadata is also rejected on open and delete.
        let crc_only = dir.path().join("crc-only.crc");
        std::fs::write(&crc_only, b"mystery-crc").unwrap();
        assert_eq!(
            block_on(coordinator::delete_secure_coordinated(
                dir.path().to_path_buf(),
                "crc-only".into(),
                scope.clone(),
                |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
                || async { Ok(()) },
            ))
            .unwrap_err()
            .code(),
            "invalid-argument"
        );
        assert!(crc_only.exists());

        // 6. Reserved specialCharacter directory name is rejected case-insensitively.
        for reserved in ["specialCharacter", "SPECIALCHARACTER", "specialcharacter"] {
            assert_eq!(
                secure::normalize_store_id(Some(reserved))
                    .unwrap_err()
                    .code(),
                "invalid-argument"
            );
            assert_eq!(
                block_on(coordinator::open_secure_coordinated(
                    dir.path().to_path_buf(),
                    reserved.into(),
                    scope.clone(),
                    || async { Ok(Zeroizing::new(vec![0x11; 32])) },
                    |r, config, lease| async move {
                        StorageHandle::open_secure_with_config(&r, config, lease)
                    },
                ))
                .err()
                .unwrap()
                .code(),
                "invalid-argument"
            );
        }

        // 7. Inaccessible ancestor directory propagates io error instead of returning Ok(false).
        let locked = dir.path().join("locked-ancestor");
        std::fs::create_dir(&locked).unwrap();
        let locked_mode = std::fs::metadata(&locked).unwrap().permissions().mode();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let del_err = block_on(coordinator::delete_secure_coordinated(
            locked.join("store"),
            "alpha".into(),
            scope,
            |r, id| async move { coordinator::remove_mmkv_storage(&r, &id) },
            || async { Ok(()) },
        ));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(locked_mode)).unwrap();
        assert_eq!(del_err.unwrap_err().code(), "io");
    }
}
