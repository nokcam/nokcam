package com.nokcam.app

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Log
import java.security.KeyStore
import java.security.MessageDigest
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Хранение секретов (ключ бота, хеш PIN) в защищённом хранилище Android Keystore (ТЗ, п. 5.15). */
class SecretStore(context: Context) {
    private val appContext = context.applicationContext
    private val prefs = appContext.getSharedPreferences("nokcam_secrets", Context.MODE_PRIVATE)

    private fun getOrCreateKey(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        return generator.generateKey()
    }

    fun putToken(token: String) = putSecret("bot_token", token)

    fun hasToken(): Boolean = prefs.contains("bot_token")

    fun getToken(): String? = getSecret("bot_token")

    /** Шифрует произвольный секрет (ключ системы камеры, токен) через Android Keystore AES/GCM. */
    fun putSecret(key: String, value: String) {
        try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, getOrCreateKey())
            val encrypted = cipher.doFinal(value.toByteArray(Charsets.UTF_8))
            val payload = Base64.encodeToString(cipher.iv, Base64.NO_WRAP) + ":" +
                Base64.encodeToString(encrypted, Base64.NO_WRAP)
            prefs.edit().putString(key, payload).apply()
        } catch (e: Exception) {
            Log.e("nokcam", "Не удалось сохранить секрет $key в Keystore", e)
        }
    }

    fun getSecret(key: String): String? {
        val payload = prefs.getString(key, null) ?: return null
        return try {
            val parts = payload.split(":", limit = 2)
            if (parts.size != 2) return null
            val iv = Base64.decode(parts[0], Base64.NO_WRAP)
            val encrypted = Base64.decode(parts[1], Base64.NO_WRAP)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(128, iv))
            String(cipher.doFinal(encrypted), Charsets.UTF_8)
        } catch (e: Exception) {
            Log.e("nokcam", "Не удалось прочитать секрет $key из Keystore", e)
            null
        }
    }

    fun setPin(pin: String) {
        val salt = ByteArray(16).also { SecureRandom().nextBytes(it) }
        val hash = pinHashPbkdf2(pin, salt, PBKDF2_ITERATIONS)
        prefs.edit()
            .putString("pin_salt", Base64.encodeToString(salt, Base64.NO_WRAP))
            .putString("pin_hash", Base64.encodeToString(hash, Base64.NO_WRAP))
            .putString("pin_kdf", "pbkdf2")
            .putInt("pin_iter", PBKDF2_ITERATIONS)
            .apply()
    }

    fun verifyPin(pin: String): Boolean {
        val salt = prefs.getString("pin_salt", null)?.let { Base64.decode(it, Base64.NO_WRAP) } ?: return false
        val expected = prefs.getString("pin_hash", null) ?: return false
        val isPbkdf2 = prefs.getString("pin_kdf", null) == "pbkdf2"
        if (isPbkdf2) {
            val iterations = prefs.getInt("pin_iter", PBKDF2_ITERATIONS).coerceAtLeast(10_000)
            val actual = Base64.encodeToString(pinHashPbkdf2(pin, salt, iterations), Base64.NO_WRAP)
            return MessageDigest.isEqual(actual.toByteArray(), expected.toByteArray())
        }
        // Миграция со старого одиночного SHA-256 на PBKDF2 при первом успешном вводе.
        val legacyActual = Base64.encodeToString(pinHashLegacySha256(pin, salt), Base64.NO_WRAP)
        val ok = MessageDigest.isEqual(legacyActual.toByteArray(), expected.toByteArray())
        if (ok) setPin(pin)
        return ok
    }

    private fun pinHashPbkdf2(pin: String, salt: ByteArray, iterations: Int): ByteArray {
        val spec = javax.crypto.spec.PBEKeySpec(pin.toCharArray(), salt, iterations, 256)
        return try {
            val factory = javax.crypto.SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256")
            factory.generateSecret(spec).encoded
        } catch (e: Exception) {
            Log.w("nokcam", "PBKDF2WithHmacSHA256 недоступен, используем PBKDF2WithHmacSHA1: ${e.message}")
            val factory = javax.crypto.SecretKeyFactory.getInstance("PBKDF2WithHmacSHA1")
            factory.generateSecret(spec).encoded
        } finally {
            spec.clearPassword()
        }
    }

    private fun pinHashLegacySha256(pin: String, salt: ByteArray): ByteArray {
        val digest = MessageDigest.getInstance("SHA-256")
        digest.update(salt)
        digest.update(pin.toByteArray(Charsets.UTF_8))
        return digest.digest()
    }

    data class NamedPin(
        val id: String,
        val label: String,
        val canArm: Boolean,
        val canDisarm: Boolean,
        val canDismiss: Boolean,
    )

    private data class StoredNamedPin(
        val info: NamedPin,
        val saltB64: String,
        val hashB64: String,
        val iterations: Int,
    )

    fun listNamedPins(): List<NamedPin> = readNamedPins().map { it.info }

    private fun readNamedPins(): List<StoredNamedPin> {
        val raw = getSecret("named_pins") ?: return emptyList()
        return try {
            val arr = org.json.JSONArray(raw)
            (0 until arr.length()).mapNotNull { i ->
                val o = arr.optJSONObject(i) ?: return@mapNotNull null
                StoredNamedPin(
                    info = NamedPin(
                        id = o.optString("id"),
                        label = o.optString("label"),
                        canArm = o.optBoolean("can_arm", true),
                        canDisarm = o.optBoolean("can_disarm", false),
                        canDismiss = o.optBoolean("can_dismiss", true),
                    ),
                    saltB64 = o.optString("salt"),
                    hashB64 = o.optString("hash"),
                    iterations = o.optInt("iter", PBKDF2_ITERATIONS),
                )
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось прочитать список именованных PIN: ${e.message}")
            emptyList()
        }
    }

    private fun writeNamedPins(items: List<StoredNamedPin>) {
        val arr = org.json.JSONArray()
        for (p in items) {
            arr.put(
                org.json.JSONObject()
                    .put("id", p.info.id)
                    .put("label", p.info.label)
                    .put("can_arm", p.info.canArm)
                    .put("can_disarm", p.info.canDisarm)
                    .put("can_dismiss", p.info.canDismiss)
                    .put("salt", p.saltB64)
                    .put("hash", p.hashB64)
                    .put("iter", p.iterations),
            )
        }
        putSecret("named_pins", arr.toString())
    }

    @Synchronized
    fun saveNamedPin(
        id: String?,
        label: String,
        pin: String,
        canArm: Boolean,
        canDisarm: Boolean,
        canDismiss: Boolean,
    ): NamedPin {
        require(pin.length == 4 && pin.all { it.isDigit() }) { "PIN должен состоять из 4 цифр" }
        val cleanLabel = label.trim().take(40).ifEmpty { "Код" }
        val items = readNamedPins().toMutableList()
        val pinId = id?.takeIf { it.isNotBlank() } ?: "p${System.currentTimeMillis()}"
        items.removeAll { it.info.id == pinId || (id == null && it.info.label == cleanLabel) }
        val salt = ByteArray(16).also { SecureRandom().nextBytes(it) }
        val info = NamedPin(pinId, cleanLabel, canArm, canDisarm, canDismiss)
        items.add(
            StoredNamedPin(
                info = info,
                saltB64 = Base64.encodeToString(salt, Base64.NO_WRAP),
                hashB64 = Base64.encodeToString(pinHashPbkdf2(pin, salt, PBKDF2_ITERATIONS), Base64.NO_WRAP),
                iterations = PBKDF2_ITERATIONS,
            ),
        )
        writeNamedPins(items)
        return info
    }

    @Synchronized
    fun deleteNamedPin(id: String) {
        writeNamedPins(readNamedPins().filterNot { it.info.id == id })
    }

    /** Находит именованный PIN по вводу; владельческий PIN в этот список не входит. */
    fun matchNamedPin(pin: String): NamedPin? {
        if (pin.length != 4 || !pin.all { it.isDigit() }) return null
        for (stored in readNamedPins()) {
            val salt = Base64.decode(stored.saltB64, Base64.NO_WRAP)
            val actual = Base64.encodeToString(pinHashPbkdf2(pin, salt, stored.iterations), Base64.NO_WRAP)
            if (MessageDigest.isEqual(actual.toByteArray(), stored.hashB64.toByteArray())) return stored.info
        }
        return null
    }

    companion object {
        private const val KEY_ALIAS = "nokcam_master_key"
        private const val PBKDF2_ITERATIONS = 120_000
    }
}
