export type SecureAccessible =
  | "after-first-unlock"
  | "when-unlocked"
  | "when-unlocked-this-device-only"
  | "after-first-unlock-this-device-only"
  | "when-passcode-set-this-device-only";

export interface OpenStorageOptions {
  id?: string | null;
  encryptionKey?: (Uint8Array | ArrayBuffer) | null;
  aes256?: boolean | null;
}

export interface SecureOptions {
  service?: string | null;
  accessGroup?: string | null;
}

export interface SecureWriteOptions {
  service?: string | null;
  accessGroup?: string | null;
  accessible?: SecureAccessible | null;
}

export interface OpenSecureStorageOptions {
  id?: string | null;
  service?: string | null;
  accessGroup?: string | null;
  accessible?: SecureAccessible | null;
}

export interface StorageHandle {
  close(): void;
  getString(key: string): string | null;
  setString(key: string, value: string): boolean;
  getNumber(key: string): number | null;
  setNumber(key: string, value: number): boolean;
  getBool(key: string): boolean | null;
  setBool(key: string, value: boolean): boolean;
  getBytes(key: string): Uint8Array | ArrayBuffer | null;
  setBytes(key: string, value: Uint8Array | ArrayBuffer): boolean;
  contains(key: string): boolean;
  getAllKeys(): Array<string>;
  count(): number;
  totalSize(): number;
  actualSize(): number;
  remove(key: string): boolean;
  removeKeys(keys: Array<string>): boolean;
  clearAll(): void;
  trim(): void;
  syncStore(): void;
  reKey(encryptionKey?: (Uint8Array | ArrayBuffer) | null, aes256?: boolean | null): boolean;
  closeStore(): void;
  getStringAsync(key: string): Promise<string | null>;
  setStringAsync(key: string, value: string): Promise<boolean>;
  getBytesAsync(key: string): Promise<Uint8Array | ArrayBuffer | null>;
  setBytesAsync(key: string, value: Uint8Array | ArrayBuffer): Promise<boolean>;
  removeAsync(key: string): Promise<boolean>;
  multiGet(keys: Array<string>): Promise<Array<[string, string | null]>>;
  multiSet(entries: Array<[string, string]>): Promise<void>;
  multiRemove(keys: Array<string>): Promise<void>;
  getAllKeysAsync(): Promise<Array<string>>;
  clearAllAsync(): Promise<void>;
  trimAsync(): Promise<void>;
  syncAsync(): Promise<void>;
  reKeyAsync(encryptionKey?: (Uint8Array | ArrayBuffer) | null, aes256?: boolean | null): Promise<boolean>;
}

const UNAVAILABLE = "[storage:closed] Impasto native storage is unavailable";

export function openStorage(_options?: OpenStorageOptions | null): StorageHandle {
  throw new Error(UNAVAILABLE);
}

export async function openSecureStorage(_options?: OpenSecureStorageOptions | null): Promise<StorageHandle> {
  throw new Error(UNAVAILABLE);
}

export function openTestStorage(
  _id?: string | null,
  _encryptionKey?: (Uint8Array | ArrayBuffer) | null,
  _aes256?: boolean | null,
): StorageHandle {
  throw new Error(UNAVAILABLE);
}

export function deleteStorage(_id: string): boolean {
  throw new Error(UNAVAILABLE);
}

export async function deleteSecureStorage(_id: string, _options?: SecureOptions | null): Promise<boolean> {
  throw new Error(UNAVAILABLE);
}

export function isSecureHostAvailable(): boolean {
  return false;
}

export async function secureGet(_key: string, _options?: SecureOptions | null): Promise<string | null> {
  throw new Error("[storage:host-unavailable] Secure storage host is unavailable");
}

export async function secureSet(_key: string, _value: string, _options?: SecureWriteOptions | null): Promise<void> {
  throw new Error("[storage:host-unavailable] Secure storage host is unavailable");
}

export async function secureRemove(_key: string, _options?: SecureOptions | null): Promise<void> {
  throw new Error("[storage:host-unavailable] Secure storage host is unavailable");
}

export async function secureContains(_key: string, _options?: SecureOptions | null): Promise<boolean> {
  throw new Error("[storage:host-unavailable] Secure storage host is unavailable");
}

export async function secureClear(_options?: SecureOptions | null): Promise<void> {
  throw new Error("[storage:host-unavailable] Secure storage host is unavailable");
}
