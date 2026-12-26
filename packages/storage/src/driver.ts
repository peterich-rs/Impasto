import * as native from "@impasto/storage/native";
import type { StorageHandle } from "@impasto/storage/native";
import type { AsyncStorage, BytesInput, Storage } from "./types";

export const DEFAULT_STORE_ID = "mmkv.default";
export const DEFAULT_SECURE_STORE_ID = "mmkv.secure.default";

export { native as storageDriver };
export type { StorageHandle as NativeStorageHandle };

function closedError(): Error {
  return new Error("[storage:closed] Storage handle is closed");
}

function toUint8Array(raw: Uint8Array | ArrayBuffer | null): Uint8Array | null {
  if (raw === null) return null;
  return raw instanceof Uint8Array ? raw : new Uint8Array(raw);
}

export function wrapStorageHandle(
  id: string,
  handle: StorageHandle,
  onClose?: () => void,
): Storage {
  let closed = false;
  const active = (): StorageHandle => {
    if (closed) throw closedError();
    return handle;
  };
  return {
    id,
    getString: key => active().getString(key),
    setString: (key, value) => active().setString(key, value),
    getNumber: key => active().getNumber(key),
    setNumber: (key, value) => active().setNumber(key, value),
    getBoolean: key => active().getBool(key),
    setBoolean: (key, value) => active().setBool(key, value),
    getBytes: key => toUint8Array(active().getBytes(key)),
    setBytes: (key, value) => active().setBytes(key, value),
    getJson<T = unknown>(key: string): T | null {
      const raw = active().getString(key);
      if (raw === null) return null;
      return JSON.parse(raw) as T;
    },
    setJson: (key, value) => {
      const encoded = JSON.stringify(value);
      if (encoded === undefined) {
        throw new TypeError("[storage:invalid-argument] JSON value cannot be undefined");
      }
      return active().setString(key, encoded);
    },
    contains: key => active().contains(key),
    getAllKeys: () => active().getAllKeys(),
    count: () => active().count(),
    totalSize: () => active().totalSize(),
    actualSize: () => active().actualSize(),
    remove: key => active().remove(key),
    removeKeys: keys => active().removeKeys(keys),
    clearAll: () => active().clearAll(),
    trim: () => active().trim(),
    sync: () => active().syncStore(),
    reKey: (encryptionKey, options) => active().reKey(encryptionKey, options?.aes256 ?? false),
    close() {
      if (closed) return;
      closed = true;
      onClose?.();
      handle.closeStore();
      handle.close();
    },
  };
}

export function wrapAsyncStorageHandle(
  id: string,
  handle: StorageHandle,
  onClose?: () => void,
): AsyncStorage {
  let closed = false;
  const active = (): StorageHandle => {
    if (closed) throw closedError();
    return handle;
  };
  return {
    id,
    async getItem(key: string) {
      return active().getStringAsync(key);
    },
    async setItem(key: string, value: string) {
      const written = await active().setStringAsync(key, value);
      if (!written) throw new Error("[storage:io] Failed to write entry to storage");
    },
    async removeItem(key: string) {
      await active().removeAsync(key);
    },
    async getBytes(key: string) {
      return toUint8Array(await active().getBytesAsync(key));
    },
    async setBytes(key: string, value: BytesInput) {
      const written = await active().setBytesAsync(key, value);
      if (!written) throw new Error("[storage:io] Failed to write binary entry to storage");
    },
    async getJson<T = unknown>(key: string): Promise<T | null> {
      const raw = await active().getStringAsync(key);
      if (raw === null) return null;
      return JSON.parse(raw) as T;
    },
    async setJson(key: string, value: unknown) {
      const encoded = JSON.stringify(value);
      if (encoded === undefined) {
        throw new TypeError("[storage:invalid-argument] JSON value cannot be undefined");
      }
      const written = await active().setStringAsync(key, encoded);
      if (!written) throw new Error("[storage:io] Failed to write JSON entry to storage");
    },
    async multiGet(keys: string[]) {
      return active().multiGet(keys);
    },
    async multiSet(entries: Array<[string, string]>) {
      return active().multiSet(entries);
    },
    async multiRemove(keys: string[]) {
      return active().multiRemove(keys);
    },
    async getAllKeys() {
      return active().getAllKeysAsync();
    },
    async clear() {
      return active().clearAllAsync();
    },
    async trim() {
      return active().trimAsync();
    },
    async sync() {
      return active().syncAsync();
    },
    async reKey(encryptionKey: BytesInput | null, options?: { aes256?: boolean }) {
      return active().reKeyAsync(encryptionKey, options?.aes256 ?? null);
    },
    close() {
      if (closed) return;
      closed = true;
      onClose?.();
      handle.closeStore();
      handle.close();
    },
  };
}
