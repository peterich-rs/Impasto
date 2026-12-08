import {
  DEFAULT_SECURE_STORE_ID,
  DEFAULT_STORE_ID,
  storageDriver as native,
  wrapAsyncStorageHandle,
  wrapStorageHandle,
} from "./driver";
import type { AsyncStorage, KeychainStore, OpenStorageOptions, SecureOptions, Storage } from "./types";

const DEFAULT_TEST_KEY = new Uint8Array(32).fill(0x5a);

/** Creates an isolated temporary MMKV synchronous store for headless tests. Call `close()` when done. */
export function createTestStorage(options?: OpenStorageOptions): Storage {
  const id = options?.id ?? DEFAULT_STORE_ID;
  const handle = native.openTestStorage(options?.id, options?.encryptionKey, options?.aes256);
  return wrapStorageHandle(id, handle);
}

/** Creates an isolated temporary MMKV asynchronous store for headless tests. Call `close()` when done. */
export function createTestAsyncStorage(options?: OpenStorageOptions): AsyncStorage {
  const id = options?.id ?? DEFAULT_STORE_ID;
  const handle = native.openTestStorage(options?.id, options?.encryptionKey, options?.aes256);
  return wrapAsyncStorageHandle(id, handle);
}

/** Creates an isolated temporary AES-256 encrypted MMKV store for headless tests. Call `close()` when done. */
export function createTestSecureStorage(options?: {
  id?: string;
  encryptionKey?: Uint8Array;
}): Storage {
  const id = options?.id ?? DEFAULT_SECURE_STORE_ID;
  const key = options?.encryptionKey ?? DEFAULT_TEST_KEY;
  const handle = native.openTestStorage(id, key, true);
  return wrapStorageHandle(id, handle);
}

function scopeKey(options?: SecureOptions): string {
  return `${options?.service ?? ""}\0${options?.accessGroup ?? ""}`;
}

/** Creates an in-memory Keychain/Keystore mock for headless unit tests. */
export function mockKeychain(initial?: Record<string, string>): KeychainStore {
  const scopes = new Map<string, Map<string, string>>();
  const getScope = (options?: SecureOptions): Map<string, string> => {
    const k = scopeKey(options);
    let map = scopes.get(k);
    if (!map) {
      map = new Map<string, string>();
      scopes.set(k, map);
    }
    return map;
  };

  if (initial) {
    const defaultScope = getScope();
    for (const [k, v] of Object.entries(initial)) {
      if (!k) throw new Error("[storage:invalid-argument] secure storage key cannot be empty");
      defaultScope.set(k, v);
    }
  }

  return {
    async get(key, options) {
      if (!key) throw new Error("[storage:invalid-argument] secure storage key cannot be empty");
      return getScope(options).get(key) ?? null;
    },
    async set(key, value, options) {
      if (!key) throw new Error("[storage:invalid-argument] secure storage key cannot be empty");
      getScope(options).set(key, value);
    },
    async remove(key, options) {
      if (!key) throw new Error("[storage:invalid-argument] secure storage key cannot be empty");
      getScope(options).delete(key);
    },
    async contains(key, options) {
      if (!key) throw new Error("[storage:invalid-argument] secure storage key cannot be empty");
      return getScope(options).has(key);
    },
    async clear(options) {
      getScope(options).clear();
    },
  };
}
