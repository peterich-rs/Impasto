package dev.impasto.plugins.storage

import android.app.KeyguardManager
import android.content.Context
import android.content.SharedPreferences
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import dev.impasto.host.ImpastoNativeRequest
import dev.impasto.host.ImpastoRuntime
import org.json.JSONException
import org.json.JSONObject
import java.nio.charset.StandardCharsets
import java.security.KeyStore
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

object StoragePlugin {
    private const val name = "@impasto/storage"
    private const val androidKeyStore = "AndroidKeyStore"
    private const val gcmTransformation = "AES/GCM/NoPadding"
    private const val gcmTagLengthBits = 128
    private const val envelopeVersionV1: Byte = 1
    private const val envelopeVersionV2: Byte = 2
    private const val tierDefault: Byte = 0
    private const val tierUnlocked: Byte = 1
    private const val tierPasscode: Byte = 2

    private class StorageFailure(val code: String, override val message: String) : RuntimeException(message)

    private data class MasterKeyLockKey(
        val prefsName: String,
        val service: String,
        val id: String,
    )

    private val masterKeyLocks = ConcurrentHashMap<MasterKeyLockKey, Any>()
    private val keystoreAliasLocks = ConcurrentHashMap<String, Any>()

    private fun <T> withMasterKeyLock(
        prefsName: String,
        service: String,
        id: String,
        block: () -> T,
    ): T {
        val monitor = masterKeyLocks.computeIfAbsent(MasterKeyLockKey(prefsName, service, id)) { Any() }
        return synchronized(monitor) { block() }
    }

    private fun <T> withAliasLock(alias: String, block: () -> T): T {
        val monitor = keystoreAliasLocks.computeIfAbsent(alias) { Any() }
        return synchronized(monitor) { block() }
    }

    fun register(runtime: ImpastoRuntime) {
        val context = runtime.applicationContext
        val defaultService = context.packageName.ifBlank { "dev.impasto.storage" }
        val executor = Executors.newSingleThreadExecutor()

        runtime.registerNativePlugin(
            name,
            detach = {
                executor.shutdown()
                null
            },
        ) { request ->
            val action = request.operation.substringAfterLast('/')
            if (!request.operation.startsWith("$name/")) {
                request.fail("platform", "Unknown storage operation")
                return@registerNativePlugin
            }
            executor.execute {
                try {
                    val payload = JSONObject(request.payload)
                    when (action) {
                        "get" -> {
                            val key = requireNonEmpty(payload.optionalString("key"), "key")
                            val service = resolveDirectService(payload.optionalString("service"), defaultService)
                            val value = readValue(context, prefsNameSecrets(service), service, key)
                            request.resolveJson(value)
                        }
                        "set" -> {
                            val key = requireNonEmpty(payload.optionalString("key"), "key")
                            val value = payload.getString("value")
                            val service = resolveDirectService(payload.optionalString("service"), defaultService)
                            val accessible = payload.optionalString("accessible") ?: "after-first-unlock"
                            writeValue(context, prefsNameSecrets(service), service, key, value, accessible)
                            request.resolve()
                        }
                        "remove" -> {
                            val key = requireNonEmpty(payload.optionalString("key"), "key")
                            val service = resolveDirectService(payload.optionalString("service"), defaultService)
                            prefs(context, prefsNameSecrets(service)).edit().remove(key).commit()
                            request.resolve()
                        }
                        "contains" -> {
                            val key = requireNonEmpty(payload.optionalString("key"), "key")
                            val service = resolveDirectService(payload.optionalString("service"), defaultService)
                            val exists = prefs(context, prefsNameSecrets(service)).contains(key)
                            request.resolveJson(exists)
                        }
                        "clear" -> {
                            val service = resolveDirectService(payload.optionalString("service"), defaultService)
                            prefs(context, prefsNameSecrets(service)).edit().clear().commit()
                            request.resolve()
                        }
                        "getOrCreateMasterKey" -> {
                            val id = requireNonEmpty(payload.optionalString("id"), "id")
                            val service = resolveDirectService(payload.optionalString("service"), defaultService)
                            val accessible =
                                payload.optionalString("accessible") ?: "after-first-unlock-this-device-only"
                            val byteLength = payload.optInt("byteLength", 32)
                            if (byteLength !in 16..32) {
                                throw StorageFailure("invalid-argument", "master key byteLength must be between 16 and 32")
                            }
                            val hex = getOrCreateMasterKey(context, service, id, accessible, byteLength)
                            request.resolveJson(hex)
                        }
                        "deleteMasterKey" -> {
                            val id = requireNonEmpty(payload.optionalString("id"), "id")
                            val service = resolveDirectService(payload.optionalString("service"), defaultService)
                            if (!deleteMasterKey(context, service, id)) {
                                throw StorageFailure("platform", "Failed to delete master key")
                            }
                            request.resolve()
                        }
                        else -> request.fail("platform", "Unknown storage operation")
                    }
                } catch (failure: StorageFailure) {
                    request.fail(failure.code, failure.message)
                } catch (_: JSONException) {
                    request.fail("invalid-argument", "Invalid storage request payload")
                } catch (err: Exception) {
                    request.fail("platform", err.message ?: "Android Keystore operation failed")
                }
            }
        }
    }

    private fun JSONObject.optionalString(key: String): String? =
        if (!has(key) || isNull(key)) null else getString(key)

    private fun requireNonEmpty(value: String?, field: String): String {
        if (value.isNullOrEmpty()) {
            throw StorageFailure("invalid-argument", "secure storage $field cannot be empty")
        }
        return value
    }

    private fun resolveDirectService(requested: String?, defaultService: String): String {
        if (requested == null) {
            return defaultService
        }
        if (requested.isBlank()) {
            throw StorageFailure("invalid-argument", "secure storage service cannot be empty")
        }
        return requested
    }

    private fun serviceHash(service: String): String {
        val digest = MessageDigest.getInstance("SHA-256")
            .digest(service.toByteArray(StandardCharsets.UTF_8))
        return digest.take(12).joinToString("") { "%02x".format(it) }
    }

    private fun prefsNameSecrets(service: String): String =
        "impasto_secure_secrets_${serviceHash(service)}"

    private fun prefsNameMasterKeys(service: String): String =
        "impasto_secure_mmkv_keys_${serviceHash(service)}"

    private fun prefs(context: Context, name: String): SharedPreferences =
        context.getSharedPreferences(name, Context.MODE_PRIVATE)

    private fun keyAlias(service: String, tier: Byte): String =
        "impasto.storage.${serviceHash(service)}.v1.t$tier"

    private fun tierForAccessible(context: Context, accessible: String): Byte {
        val keyguard = context.getSystemService(KeyguardManager::class.java)
        val deviceSecure = keyguard?.isDeviceSecure == true
        return when (accessible) {
            "after-first-unlock", "after-first-unlock-this-device-only" -> tierDefault
            "when-unlocked", "when-unlocked-this-device-only" -> tierUnlocked
            "when-passcode-set-this-device-only" -> {
                if (!deviceSecure) {
                    throw StorageFailure("platform", "Device passcode or screen lock is required")
                }
                tierPasscode
            }
            else -> throw StorageFailure("invalid-argument", "Unsupported secure accessibility '$accessible'")
        }
    }

    internal fun <K> getOrCreateKeyLocked(
        alias: String,
        lookup: () -> K?,
        create: () -> K,
    ): K {
        lookup()?.let { return it }
        return withAliasLock(alias) {
            lookup() ?: create()
        }
    }

    private fun getOrCreateKey(context: Context, service: String, tier: Byte): SecretKey {
        val alias = keyAlias(service, tier)
        return getOrCreateKeyLocked(
            alias = alias,
            lookup = {
                val keyStore = KeyStore.getInstance(androidKeyStore).apply { load(null) }
                (keyStore.getEntry(alias, null) as? KeyStore.SecretKeyEntry)?.secretKey
                    ?: (keyStore.getKey(alias, null) as? SecretKey)
            },
            create = {
                val keyguard = context.getSystemService(KeyguardManager::class.java)
                val deviceSecure = keyguard?.isDeviceSecure == true
                val specBuilder = KeyGenParameterSpec.Builder(
                    alias,
                    KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                )
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .setRandomizedEncryptionRequired(true)

                if (Build.VERSION.SDK_INT >= 28 && deviceSecure && (tier == tierUnlocked || tier == tierPasscode)) {
                    specBuilder.setUnlockedDeviceRequired(true)
                }

                val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, androidKeyStore)
                generator.init(specBuilder.build())
                generator.generateKey()
            },
        )
    }

    internal fun buildAad(prefsName: String, service: String, key: String, tier: Byte): ByteArray =
        "v2\u0000${prefsName.length}:$prefsName\u0000${service.length}:$service\u0000${key.length}:$key\u0000${tier.toInt() and 0xFF}"
            .toByteArray(StandardCharsets.UTF_8)

    internal fun encryptEnvelope(
        secretKey: SecretKey,
        tier: Byte,
        prefsName: String,
        service: String,
        key: String,
        plaintext: ByteArray,
    ): ByteArray {
        val cipher = Cipher.getInstance(gcmTransformation)
        cipher.init(Cipher.ENCRYPT_MODE, secretKey)
        val iv = cipher.iv
        if (iv.isEmpty() || iv.size > 255) {
            throw StorageFailure("platform", "Unexpected AES-GCM IV length")
        }
        cipher.updateAAD(buildAad(prefsName, service, key, tier))
        val ciphertext = cipher.doFinal(plaintext)
        val envelope = ByteArray(3 + iv.size + ciphertext.size)
        envelope[0] = envelopeVersionV2
        envelope[1] = tier
        envelope[2] = iv.size.toByte()
        System.arraycopy(iv, 0, envelope, 3, iv.size)
        System.arraycopy(ciphertext, 0, envelope, 3 + iv.size, ciphertext.size)
        return envelope
    }

    internal fun decryptEnvelope(
        envelope: ByteArray,
        prefsName: String,
        service: String,
        key: String,
        lookupKey: (Byte) -> SecretKey,
    ): ByteArray {
        if (envelope.size < 4) {
            throw StorageFailure("platform", "Corrupted encrypted storage envelope")
        }
        val version = envelope[0]
        if (version != envelopeVersionV1 && version != envelopeVersionV2) {
            throw StorageFailure("platform", "Corrupted encrypted storage envelope")
        }
        val tier = envelope[1]
        val ivLength = envelope[2].toInt() and 0xFF
        if (ivLength == 0 || 3 + ivLength >= envelope.size) {
            throw StorageFailure("platform", "Corrupted encrypted storage IV")
        }
        val secretKey = lookupKey(tier)
        val cipher = Cipher.getInstance(gcmTransformation)
        cipher.init(
            Cipher.DECRYPT_MODE,
            secretKey,
            GCMParameterSpec(gcmTagLengthBits, envelope, 3, ivLength),
        )
        if (version == envelopeVersionV2) {
            cipher.updateAAD(buildAad(prefsName, service, key, tier))
        }
        return cipher.doFinal(envelope, 3 + ivLength, envelope.size - 3 - ivLength)
    }

    private fun encrypt(
        context: Context,
        prefsName: String,
        service: String,
        key: String,
        accessible: String,
        plaintext: ByteArray,
    ): String {
        val tier = tierForAccessible(context, accessible)
        val secretKey = getOrCreateKey(context, service, tier)
        val envelope = encryptEnvelope(secretKey, tier, prefsName, service, key, plaintext)
        return Base64.encodeToString(envelope, Base64.NO_WRAP)
    }

    private fun decrypt(
        context: Context,
        prefsName: String,
        service: String,
        key: String,
        encoded: String,
    ): ByteArray {
        val envelope = Base64.decode(encoded, Base64.DEFAULT)
        return decryptEnvelope(envelope, prefsName, service, key) { tier ->
            val keyStore = KeyStore.getInstance(androidKeyStore).apply { load(null) }
            keyStore.getKey(keyAlias(service, tier), null) as? SecretKey
                ?: throw StorageFailure("platform", "Android Keystore key is unavailable")
        }
    }

    private fun readValue(context: Context, prefsName: String, service: String, key: String): String? {
        val encoded = prefs(context, prefsName).getString(key, null) ?: return null
        val bytes = decrypt(context, prefsName, service, key, encoded)
        return String(bytes, StandardCharsets.UTF_8)
    }

    private fun writeValue(
        context: Context,
        prefsName: String,
        service: String,
        key: String,
        value: String,
        accessible: String,
    ) {
        val encoded = encrypt(
            context,
            prefsName,
            service,
            key,
            accessible,
            value.toByteArray(StandardCharsets.UTF_8),
        )
        if (!prefs(context, prefsName).edit().putString(key, encoded).commit()) {
            throw StorageFailure("platform", "Failed to persist encrypted entry")
        }
    }

    internal fun getOrCreateMasterKeyLocked(
        prefsName: String,
        service: String,
        id: String,
        byteLength: Int,
        read: () -> String?,
        write: (String) -> Unit,
    ): String = withMasterKeyLock(prefsName, service, id) {
        val expectedHexLength = byteLength * 2
        val existing = read()
        if (existing != null && existing.length == expectedHexLength) {
            return@withMasterKeyLock existing
        }
        val raw = ByteArray(byteLength)
        val hex = try {
            SecureRandom().nextBytes(raw)
            raw.joinToString("") { "%02x".format(it) }
        } finally {
            raw.fill(0)
        }
        write(hex)
        val confirmed = read()
        if (confirmed == null || confirmed.length != expectedHexLength) {
            throw IllegalStateException("Failed to verify persisted master key")
        }
        confirmed
    }

    internal fun deleteMasterKeyLocked(
        prefsName: String,
        service: String,
        id: String,
        remove: () -> Boolean,
    ): Boolean = withMasterKeyLock(prefsName, service, id) {
        remove()
    }

    private fun getOrCreateMasterKey(
        context: Context,
        service: String,
        id: String,
        accessible: String,
        byteLength: Int,
    ): String {
        val prefsName = prefsNameMasterKeys(service)
        return getOrCreateMasterKeyLocked(
            prefsName = prefsName,
            service = service,
            id = id,
            byteLength = byteLength,
            read = { readValue(context, prefsName, service, id) },
            write = { hex -> writeValue(context, prefsName, service, id, hex, accessible) },
        )
    }

    private fun deleteMasterKey(context: Context, service: String, id: String): Boolean {
        val prefsName = prefsNameMasterKeys(service)
        return deleteMasterKeyLocked(
            prefsName = prefsName,
            service = service,
            id = id,
            remove = { prefs(context, prefsName).edit().remove(id).commit() },
        )
    }
}
