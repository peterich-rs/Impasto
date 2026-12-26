export type BytesInput = Uint8Array | ArrayBuffer;

export interface OpenStorageOptions {
  /** Storage instance identifier. Defaults to `"mmkv.default"`. */
  id?: string | null;
  /** Optional encryption key (up to 16 bytes for AES-128 or 32 bytes for AES-256). */
  encryptionKey?: BytesInput | null;
  /** Use AES-256 instead of AES-128 when `encryptionKey` is provided. */
  aes256?: boolean | null;
}

export type SecureAccessible =
  | "after-first-unlock"
  | "when-unlocked"
  | "when-unlocked-this-device-only"
  | "after-first-unlock-this-device-only"
  | "when-passcode-set-this-device-only";

export interface SecureOptions {
  service?: string | null;
  accessGroup?: string | null;
}

export interface SecureWriteOptions extends SecureOptions {
  accessible?: SecureAccessible | null;
}

export interface OpenSecureStorageOptions extends SecureWriteOptions {
  /** Secure storage instance identifier. Defaults to `"mmkv.secure.default"`. */
  id?: string | null;
}

export interface Storage {
  readonly id: string;
  getString(key: string): string | null;
  setString(key: string, value: string): boolean;
  getNumber(key: string): number | null;
  setNumber(key: string, value: number): boolean;
  getBoolean(key: string): boolean | null;
  setBoolean(key: string, value: boolean): boolean;
  getBytes(key: string): Uint8Array | null;
  setBytes(key: string, value: BytesInput): boolean;
  getJson<T = unknown>(key: string): T | null;
  setJson(key: string, value: unknown): boolean;
  contains(key: string): boolean;
  getAllKeys(): string[];
  count(): number;
  totalSize(): number;
  actualSize(): number;
  remove(key: string): boolean;
  removeKeys(keys: string[]): boolean;
  clearAll(): void;
  trim(): void;
  sync(): void;
  reKey(encryptionKey: BytesInput | null, options?: { aes256?: boolean }): boolean;
  close(): void;
}

export interface AsyncStorage {
  readonly id: string;
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
  getBytes(key: string): Promise<Uint8Array | null>;
  setBytes(key: string, value: BytesInput): Promise<void>;
  getJson<T = unknown>(key: string): Promise<T | null>;
  setJson(key: string, value: unknown): Promise<void>;
  multiGet(keys: string[]): Promise<Array<[string, string | null]>>;
  multiSet(entries: Array<[string, string]>): Promise<void>;
  multiRemove(keys: string[]): Promise<void>;
  getAllKeys(): Promise<string[]>;
  clear(): Promise<void>;
  trim(): Promise<void>;
  sync(): Promise<void>;
  reKey(encryptionKey: BytesInput | null, options?: { aes256?: boolean }): Promise<boolean>;
  close(): void;
}

export interface KeychainStore {
  get(key: string, options?: SecureOptions): Promise<string | null>;
  set(key: string, value: string, options?: SecureWriteOptions): Promise<void>;
  remove(key: string, options?: SecureOptions): Promise<void>;
  contains(key: string, options?: SecureOptions): Promise<boolean>;
  clear(options?: SecureOptions): Promise<void>;
}
