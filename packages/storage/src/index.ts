import {
  DEFAULT_SECURE_STORE_ID,
  DEFAULT_STORE_ID,
  type NativeStorageHandle,
  storageDriver as native,
  wrapAsyncStorageHandle,
  wrapStorageHandle,
} from "./driver";
import type {
  AsyncStorage,
  BytesInput,
  KeychainStore,
  OpenSecureStorageOptions,
  OpenStorageOptions,
  SecureOptions,
  SecureWriteOptions,
  Storage,
} from "./types";

export type * from "./types";

let defaultHandle: NativeStorageHandle | undefined;
let defaultSync: Storage | undefined;
let defaultAsync: AsyncStorage | undefined;

function ensureDefaultHandle(): NativeStorageHandle {
  if (!defaultHandle) {
    defaultHandle = native.openStorage({ id: DEFAULT_STORE_ID });
  }
  return defaultHandle;
}

function defaultSyncStore(): Storage {
  if (!defaultSync) {
    defaultSync = wrapStorageHandle(DEFAULT_STORE_ID, ensureDefaultHandle());
  }
  return defaultSync;
}

function defaultAsyncStore(): AsyncStorage {
  if (!defaultAsync) {
    defaultAsync = wrapAsyncStorageHandle(DEFAULT_STORE_ID, ensureDefaultHandle());
  }
  return defaultAsync;
}

function closeDefaultHandle(): void {
  const current = defaultHandle;
  defaultHandle = undefined;
  defaultSync = undefined;
  defaultAsync = undefined;
  if (current) {
    current.closeStore();
    current.close();
  }
}

/** Opens or attaches to an MMKV storage instance with synchronous methods. */
export function openStorage(options?: OpenStorageOptions): Storage {
  const id = options?.id ?? DEFAULT_STORE_ID;
  const handle = native.openStorage(options);
  return wrapStorageHandle(id, handle);
}

/** Opens or attaches to an MMKV storage instance with async promise methods. */
export function openAsyncStorage(options?: OpenStorageOptions): AsyncStorage {
  const id = options?.id ?? DEFAULT_STORE_ID;
  const handle = native.openStorage(options);
  return wrapAsyncStorageHandle(id, handle);
}

/** Deletes the storage files for `id`. Fails with `[storage:busy]` while handles are open. */
export function deleteStorage(id: string): boolean {
  return native.deleteStorage(id);
}

/**
 * Default synchronous MMKV instance (`"mmkv.default"`).
 * Lazily opens on first access.
 */
export const storage: Storage = {
  id: DEFAULT_STORE_ID,
  getString: key => defaultSyncStore().getString(key),
  setString: (key, value) => defaultSyncStore().setString(key, value),
  getNumber: key => defaultSyncStore().getNumber(key),
  setNumber: (key, value) => defaultSyncStore().setNumber(key, value),
  getBoolean: key => defaultSyncStore().getBoolean(key),
  setBoolean: (key, value) => defaultSyncStore().setBoolean(key, value),
  getBytes: key => defaultSyncStore().getBytes(key),
  setBytes: (key, value) => defaultSyncStore().setBytes(key, value),
  getJson: <T = unknown>(key: string) => defaultSyncStore().getJson<T>(key),
  setJson: (key, value) => defaultSyncStore().setJson(key, value),
  contains: key => defaultSyncStore().contains(key),
  getAllKeys: () => defaultSyncStore().getAllKeys(),
  count: () => defaultSyncStore().count(),
  totalSize: () => defaultSyncStore().totalSize(),
  actualSize: () => defaultSyncStore().actualSize(),
  remove: key => defaultSyncStore().remove(key),
  removeKeys: keys => defaultSyncStore().removeKeys(keys),
  clearAll: () => defaultSyncStore().clearAll(),
  trim: () => defaultSyncStore().trim(),
  sync: () => defaultSyncStore().sync(),
  reKey: (encryptionKey, options) => defaultSyncStore().reKey(encryptionKey, options),
  close: closeDefaultHandle,
};

/**
 * Default async MMKV instance (`"mmkv.default"`).
 * Lazily opens on first access.
 */
export const asyncStorage: AsyncStorage = {
  id: DEFAULT_STORE_ID,
  getItem: key => defaultAsyncStore().getItem(key),
  setItem: (key, value) => defaultAsyncStore().setItem(key, value),
  removeItem: key => defaultAsyncStore().removeItem(key),
  getBytes: (key: string) => defaultAsyncStore().getBytes(key),
  setBytes: (key: string, value: BytesInput) => defaultAsyncStore().setBytes(key, value),
  getJson: <T = unknown>(key: string) => defaultAsyncStore().getJson<T>(key),
  setJson: (key, value) => defaultAsyncStore().setJson(key, value),
  multiGet: keys => defaultAsyncStore().multiGet(keys),
  multiSet: entries => defaultAsyncStore().multiSet(entries),
  multiRemove: keys => defaultAsyncStore().multiRemove(keys),
  getAllKeys: () => defaultAsyncStore().getAllKeys(),
  clear: () => defaultAsyncStore().clear(),
  trim: () => defaultAsyncStore().trim(),
  sync: () => defaultAsyncStore().sync(),
  reKey: (encryptionKey, options) => defaultAsyncStore().reKey(encryptionKey, options),
  close: closeDefaultHandle,
};

/**
 * Opens an AES-256 encrypted MMKV instance whose master key is stored in the
 * OS Keychain (Apple) or Android Keystore. Managed handles reject `reKey()` in Rust.
 */
export async function openSecureStorage(options?: OpenSecureStorageOptions): Promise<Storage> {
  const id = options?.id ?? DEFAULT_SECURE_STORE_ID;
  const handle = await native.openSecureStorage(options);
  return wrapStorageHandle(id, handle);
}

/**
 * Opens an async-friendly AES-256 encrypted MMKV instance backed by a
 * platform Keychain/Keystore master key. Managed handles reject `reKey()` in Rust.
 */
export async function openSecureAsyncStorage(options?: OpenSecureStorageOptions): Promise<AsyncStorage> {
  const id = options?.id ?? DEFAULT_SECURE_STORE_ID;
  const handle = await native.openSecureStorage(options);
  return wrapAsyncStorageHandle(id, handle);
}

/**
 * Deletes an encrypted MMKV store created by `openSecureStorage` / `openSecureAsyncStorage`
 * and removes its platform master key only after files are removed.
 * Rejects with `[storage:busy]` while handles remain open, and checks `service`/`accessGroup` consistency.
 */
export function deleteSecureStorage(id: string, options?: SecureOptions): Promise<boolean> {
  return native.deleteSecureStorage(id, options);
}

/** Reports whether the native OS Keychain / Android Keystore host is attached. */
export function isSecureHostAvailable(): boolean {
  return native.isSecureHostAvailable();
}

function mergeSecureOptions<T extends SecureOptions>(
  defaults?: SecureOptions,
  overrides?: T,
): T | undefined {
  if (!defaults && !overrides) return undefined;
  return { ...defaults, ...overrides } as T;
}

/** Creates a direct Keychain / Android Keystore small-secret store with optional scoped defaults. */
export function createKeychainStore(defaults?: SecureOptions): KeychainStore {
  return {
    get: (key, options) => native.secureGet(key, mergeSecureOptions(defaults, options)),
    set: (key, value, options) => native.secureSet(key, value, mergeSecureOptions(defaults, options)),
    remove: (key, options) => native.secureRemove(key, mergeSecureOptions(defaults, options)),
    contains: (key, options) => native.secureContains(key, mergeSecureOptions(defaults, options)),
    clear: options => native.secureClear(mergeSecureOptions(defaults, options)),
  };
}

/** Default direct OS Keychain / Android Keystore small-secret store. */
export const keychain: KeychainStore = createKeychainStore();
