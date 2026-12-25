package dev.impasto.plugins.storage

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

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
}
