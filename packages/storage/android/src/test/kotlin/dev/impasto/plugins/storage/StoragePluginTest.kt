package dev.impasto.plugins.storage

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.charset.StandardCharsets
import java.security.SecureRandom
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.SecretKeySpec

class StoragePluginTest {
    @Test
    fun concurrentGetOrCreateMasterKeyReturnsIdenticalKeyAcrossTwoHosts() {
        val store = ConcurrentHashMap<String, String>()
        val pool = Executors.newFixedThreadPool(2)
        try {
            for (round in 0 until 50) {
                val id = "master-$round"
                val service = "dev.impasto.test"
                val prefsName = "prefs-master-test"
                val writes = AtomicInteger(0)
                val start = CountDownLatch(1)

                val f1 = pool.submit<String> {
                    start.await(5, TimeUnit.SECONDS)
                    StoragePlugin.getOrCreateMasterKeyLocked(
                        prefsName = prefsName,
                        service = service,
                        id = id,
                        byteLength = 32,
                        read = { store[id] },
                        write = { value ->
                            Thread.yield()
                            writes.incrementAndGet()
                            store[id] = value
                        },
                    )
                }
                val f2 = pool.submit<String> {
                    start.await(5, TimeUnit.SECONDS)
                    StoragePlugin.getOrCreateMasterKeyLocked(
                        prefsName = prefsName,
                        service = service,
                        id = id,
                        byteLength = 32,
                        read = { store[id] },
                        write = { value ->
                            Thread.yield()
                            writes.incrementAndGet()
                            store[id] = value
                        },
                    )
                }
                start.countDown()
                val k1 = f1.get(5, TimeUnit.SECONDS)
                val k2 = f2.get(5, TimeUnit.SECONDS)
                assertEquals(64, k1.length)
                assertEquals(k1, k2)
                assertEquals(1, writes.get())
                assertEquals(k1, store[id])
            }
        } finally {
            pool.shutdownNow()
        }
    }

    @Test
    fun concurrentDeleteAndCreateMasterKeyPreservesDiskConsistency() {
        val store = ConcurrentHashMap<String, String>()
        val pool = Executors.newFixedThreadPool(2)
        try {
            for (round in 0 until 50) {
                val id = "race-$round"
                val service = "dev.impasto.test"
                val prefsName = "prefs-race-test"
                val start = CountDownLatch(1)

                val creator = pool.submit<String> {
                    start.await(5, TimeUnit.SECONDS)
                    StoragePlugin.getOrCreateMasterKeyLocked(
                        prefsName = prefsName,
                        service = service,
                        id = id,
                        byteLength = 32,
                        read = { store[id] },
                        write = { value ->
                            Thread.yield()
                            store[id] = value
                        },
                    )
                }
                val deleter = pool.submit<Boolean> {
                    start.await(5, TimeUnit.SECONDS)
                    StoragePlugin.deleteMasterKeyLocked(
                        prefsName = prefsName,
                        service = service,
                        id = id,
                        remove = {
                            Thread.yield()
                            store.remove(id)
                            true
                        },
                    )
                }
                start.countDown()
                val created = creator.get(5, TimeUnit.SECONDS)
                assertTrue(deleter.get(5, TimeUnit.SECONDS))
                assertEquals(64, created.length)
                val persisted = store[id]
                // Either delete ran before create (store holds `created`), or delete ran after create (store is empty).
                assertTrue(persisted == null || persisted == created)
            }
        } finally {
            pool.shutdownNow()
        }
    }

    @Test
    fun concurrentGetOrCreateKeySerializesAliasGeneration() {
        val keys = ConcurrentHashMap<String, String>()
        val pool = Executors.newFixedThreadPool(2)
        try {
            for (round in 0 until 50) {
                val alias = "impasto.storage.test.v1.t0.$round"
                val generated = AtomicInteger(0)
                val start = CountDownLatch(1)

                val f1 = pool.submit<String> {
                    start.await(5, TimeUnit.SECONDS)
                    StoragePlugin.getOrCreateKeyLocked(
                        alias = alias,
                        lookup = { keys[alias] },
                        create = {
                            Thread.yield()
                            val v = "key-${generated.incrementAndGet()}"
                            keys[alias] = v
                            v
                        },
                    )
                }
                val f2 = pool.submit<String> {
                    start.await(5, TimeUnit.SECONDS)
                    StoragePlugin.getOrCreateKeyLocked(
                        alias = alias,
                        lookup = { keys[alias] },
                        create = {
                            Thread.yield()
                            val v = "key-${generated.incrementAndGet()}"
                            keys[alias] = v
                            v
                        },
                    )
                }
                start.countDown()
                val k1 = f1.get(5, TimeUnit.SECONDS)
                val k2 = f2.get(5, TimeUnit.SECONDS)
                assertNotNull(k1)
                assertEquals(k1, k2)
                assertEquals(1, generated.get())
            }
        } finally {
            pool.shutdownNow()
        }
    }

    private fun testAesKey(): SecretKey {
        val bytes = ByteArray(32)
        SecureRandom().nextBytes(bytes)
        return SecretKeySpec(bytes, "AES")
    }

    @Test
    fun v2EnvelopeRoundTripSucceeds() {
        val key = testAesKey()
        val plaintext = "super-secret-master-key-value".toByteArray(StandardCharsets.UTF_8)
        val prefsName = "impasto_secure_secrets_abc123"
        val service = "dev.impasto.app"
        val entryKey = "auth_token"
        val tier: Byte = 1

        val envelope = StoragePlugin.encryptEnvelope(
            secretKey = key,
            tier = tier,
            prefsName = prefsName,
            service = service,
            key = entryKey,
            plaintext = plaintext,
        )
        assertEquals(2.toByte(), envelope[0])
        assertEquals(tier, envelope[1])

        val decrypted = StoragePlugin.decryptEnvelope(
            envelope = envelope,
            prefsName = prefsName,
            service = service,
            key = entryKey,
            lookupKey = { key },
        )
        assertArrayEquals(plaintext, decrypted)
    }

    @Test
    fun v2EnvelopeRejectsMovingCiphertextAcrossKeyServicePrefsOrTier() {
        val key = testAesKey()
        val plaintext = "bound-secret".toByteArray(StandardCharsets.UTF_8)
        val prefsName = "impasto_secure_secrets_abc123"
        val service = "dev.impasto.app"
        val entryKey = "slot_a"
        val tier: Byte = 0

        val envelope = StoragePlugin.encryptEnvelope(
            secretKey = key,
            tier = tier,
            prefsName = prefsName,
            service = service,
            key = entryKey,
            plaintext = plaintext,
        )

        // Moving ciphertext to a different `key` must fail AEAD authentication.
        assertThrows(AEADBadTagException::class.java) {
            StoragePlugin.decryptEnvelope(
                envelope = envelope,
                prefsName = prefsName,
                service = service,
                key = "slot_b",
                lookupKey = { key },
            )
        }

        // Moving ciphertext to a different `service` must fail AEAD authentication.
        assertThrows(AEADBadTagException::class.java) {
            StoragePlugin.decryptEnvelope(
                envelope = envelope,
                prefsName = prefsName,
                service = "dev.impasto.other",
                key = entryKey,
                lookupKey = { key },
            )
        }

        // Moving ciphertext to a different `prefsName` must fail AEAD authentication.
        assertThrows(AEADBadTagException::class.java) {
            StoragePlugin.decryptEnvelope(
                envelope = envelope,
                prefsName = "impasto_secure_mmkv_keys_abc123",
                service = service,
                key = entryKey,
                lookupKey = { key },
            )
        }

        // Tampering with the envelope `tier` byte must fail AEAD authentication.
        val tamperedTier = envelope.copyOf()
        tamperedTier[1] = 2
        assertThrows(AEADBadTagException::class.java) {
            StoragePlugin.decryptEnvelope(
                envelope = tamperedTier,
                prefsName = prefsName,
                service = service,
                key = entryKey,
                lookupKey = { key },
            )
        }
    }

    @Test
    fun v1LegacyEnvelopeWithoutAadStillDecryptsCleanly() {
        val key = testAesKey()
        val plaintext = "legacy-v1-secret".toByteArray(StandardCharsets.UTF_8)
        val tier: Byte = 0

        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val iv = cipher.iv
        val ciphertext = cipher.doFinal(plaintext)
        val v1Envelope = ByteArray(3 + iv.size + ciphertext.size)
        v1Envelope[0] = 1
        v1Envelope[1] = tier
        v1Envelope[2] = iv.size.toByte()
        System.arraycopy(iv, 0, v1Envelope, 3, iv.size)
        System.arraycopy(ciphertext, 0, v1Envelope, 3 + iv.size, ciphertext.size)

        val decrypted = StoragePlugin.decryptEnvelope(
            envelope = v1Envelope,
            prefsName = "impasto_secure_secrets_legacy",
            service = "dev.impasto.legacy",
            key = "legacy_key",
            lookupKey = { key },
        )
        assertArrayEquals(plaintext, decrypted)
    }
}
