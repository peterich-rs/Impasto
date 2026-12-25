import { assert, test } from "impasto:test";
import {
  asyncStorage,
  deleteStorage,
  isSecureHostAvailable,
  keychain,
  openAsyncStorage,
  openSecureStorage,
  openStorage,
  storage,
} from "../src/index";
import {
  createTestAsyncStorage,
  createTestSecureStorage,
  createTestStorage,
  mockKeychain,
} from "../src/testing";

test("sync MMKV store round-trips all types including falsy values and JSON", () => {
  const store = createTestStorage({ id: "sync-types" });
  try {
    assert.equal(store.id, "sync-types");
    assert.equal(store.getString("missing"), null);
    assert.equal(store.getNumber("missing"), null);
    assert.equal(store.getBoolean("missing"), null);
    assert.equal(store.getBytes("missing"), null);
    assert.equal(store.getJson("missing"), null);

    assert.equal(store.setString("empty", ""), true);
    assert.equal(store.getString("empty"), "");
    assert.equal(store.setString("greeting", "hello 世界"), true);
    assert.equal(store.getString("greeting"), "hello 世界");

    assert.equal(store.setNumber("zero", 0), true);
    assert.equal(store.getNumber("zero"), 0);
    assert.equal(store.setNumber("float", 42.5), true);
    assert.equal(store.getNumber("float"), 42.5);

    assert.equal(store.setBoolean("no", false), true);
    assert.equal(store.getBoolean("no"), false);
    assert.equal(store.setBoolean("yes", true), true);
    assert.equal(store.getBoolean("yes"), true);

    assert.equal(store.setBytes("empty-bytes", new Uint8Array(0)), true);
    const emptyBytes = store.getBytes("empty-bytes");
    assert.equal(emptyBytes instanceof Uint8Array, true);
    assert.equal(emptyBytes?.length, 0);

    const binary = new Uint8Array([0, 1, 127, 255]);
    assert.equal(store.setBytes("binary", binary), true);
    assert.deepEqual(store.getBytes("binary"), binary);

    const payload = { ok: true, nested: ["a", 2, null] };
    assert.equal(store.setJson("json", payload), true);
    assert.deepEqual(store.getJson("json"), payload);

    assert.equal(store.contains("empty"), true);
    assert.equal(store.count(), 9);
    assert.equal(store.totalSize() > 0, true);
    assert.equal(store.actualSize() > 0, true);
    assert.equal(store.getAllKeys().sort().length, 9);

    assert.equal(store.remove("greeting"), true);
    assert.equal(store.getString("greeting"), null);
    assert.equal(store.removeKeys(["zero", "float"]), true);
    assert.equal(store.count(), 6);

    store.trim();
    store.sync();
    store.clearAll();
    assert.equal(store.count(), 0);
  } finally {
    store.close();
  }
});

test("async MMKV store supports getItem, setItem, bytes, JSON, and batch ops", async () => {
  const store = createTestAsyncStorage({ id: "async-ops" });
  try {
    assert.equal(await store.getItem("missing"), null);
    await store.setItem("token", "abc");
    assert.equal(await store.getItem("token"), "abc");

    const bytes = new Uint8Array([9, 8, 7, 0]);
    await store.setBytes("bin", bytes);
    assert.deepEqual(await store.getBytes("bin"), bytes);

    await store.setJson("prefs", { theme: "dark", zoom: 1.5 });
    assert.deepEqual(await store.getJson("prefs"), { theme: "dark", zoom: 1.5 });

    await store.multiSet([
      ["k1", "v1"],
      ["k2", "v2"],
    ]);
    assert.deepEqual(await store.multiGet(["k1", "absent", "k2"]), [
      ["k1", "v1"],
      ["absent", null],
      ["k2", "v2"],
    ]);

    await store.multiRemove(["k1", "k2"]);
    assert.equal(await store.getItem("k1"), null);
    await store.removeItem("token");
    assert.equal(await store.getItem("token"), null);
    assert.equal((await store.getAllKeys()).includes("bin"), true);
    await store.trim();
    await store.sync();
    assert.equal(await store.reKey(new Uint8Array(32).fill(7), { aes256: true }), true);
    assert.equal(await store.reKey(null), true);
    assert.deepEqual(await store.getJson("prefs"), { theme: "dark", zoom: 1.5 });
    await store.clear();
    assert.deepEqual(await store.getAllKeys(), []);
  } finally {
    store.close();
  }
});

test("supports encryption, reKey rotation, test secure helper, and safe delete lifecycle", async () => {
  const key128 = new Uint8Array(16).fill(1);
  const key256 = new Uint8Array(32).fill(2);

  const encrypted = createTestSecureStorage({ id: "vault-helper" });
  try {
    assert.equal(encrypted.setString("secret", "hidden"), true);
    assert.equal(encrypted.getString("secret"), "hidden");
    assert.equal(encrypted.reKey(key128, { aes256: false }), true);
    assert.equal(encrypted.reKey(key256, { aes256: true }), true);
    assert.equal(encrypted.reKey(null), true);
    assert.equal(encrypted.getString("secret"), "hidden");
  } finally {
    encrypted.close();
  }

  const persistent = openStorage({ id: "reopen-delete", encryptionKey: key256, aes256: true });
  try {
    assert.equal(persistent.setString("k", "v"), true);
    assert.throws(
      () => deleteStorage("reopen-delete"),
      (error: unknown) => String(error).includes("[storage:busy]"),
    );
  } finally {
    persistent.close();
  }

  assert.throws(
    () => persistent.getString("k"),
    (error: unknown) => String(error).includes("[storage:closed]"),
  );

  const reopened = openAsyncStorage({ id: "reopen-delete", encryptionKey: key256, aes256: true });
  try {
    assert.equal(await reopened.getItem("k"), "v");
  } finally {
    reopened.close();
  }

  assert.equal(deleteStorage("reopen-delete"), true);
  assert.equal(deleteStorage("reopen-delete"), false);

  storage.setString("shared-key", "from-sync");
  assert.equal(await asyncStorage.getItem("shared-key"), "from-sync");
  storage.close();
});

test("secure host detection and mockKeychain scoping work in headless tests", async () => {
  assert.equal(isSecureHostAvailable(), false);
  await assert.rejects(
    () => openSecureStorage({ id: "vault" }),
    (error: unknown) => String(error).includes("[storage:host-unavailable]"),
  );
  await assert.rejects(
    () => keychain.get("token"),
    (error: unknown) => String(error).includes("[storage:host-unavailable]"),
  );

  const mock = mockKeychain({ seed: "value" });
  assert.equal(await mock.get("seed"), "value");
  await mock.set("token", "s1", { accessible: "after-first-unlock" });
  await mock.set("token", "s2", { service: "other.service" });
  assert.equal(await mock.get("token"), "s1");
  assert.equal(await mock.get("token", { service: "other.service" }), "s2");
  assert.equal(await mock.contains("token"), true);
  await mock.remove("token");
  assert.equal(await mock.contains("token"), false);
  assert.equal(await mock.get("token", { service: "other.service" }), "s2");
  await mock.clear({ service: "other.service" });
  assert.equal(await mock.get("token", { service: "other.service" }), null);
});
