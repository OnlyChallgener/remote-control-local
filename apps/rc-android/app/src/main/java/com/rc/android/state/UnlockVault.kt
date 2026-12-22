package com.rc.android.state

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

data class UnlockVaultMeta(
    val isPin: Boolean,
    val auto: Boolean,
)

/**
 * Hardware-backed AndroidKeyStore AES-256-GCM local credential vault.
 * Plaintext PINs/passwords are never persisted to disk, backed up, or synced.
 */
object UnlockVault {
    private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
    private const val KEY_ALIAS = "rc_unlock_vault_v1"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val GCM_TAG_BITS = 128
    private const val MAX_SECRET_BYTES = 256
    private const val FILE_NAME = "unlock-vault.json"

    private fun vaultFile(context: Context): File = File(context.filesDir, FILE_NAME)

    private fun getOrCreateKey(): SecretKey {
        val ks = KeyStore.getInstance(KEYSTORE_PROVIDER).apply { load(null) }
        (ks.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
        val kg = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE_PROVIDER)
        val spec = KeyGenParameterSpec.Builder(
            KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .setRandomizedEncryptionRequired(true)
            .build()
        kg.init(spec)
        return kg.generateKey()
    }

    private fun readRoot(context: Context): JSONObject {
        val f = vaultFile(context)
        if (!f.isFile) return JSONObject()
        return runCatching { JSONObject(f.readText(Charsets.UTF_8)) }.getOrElse { JSONObject() }
    }

    private fun writeRoot(context: Context, root: JSONObject): Boolean {
        val f = vaultFile(context)
        val tmp = File(f.parentFile, "$FILE_NAME.tmp")
        return runCatching {
            tmp.writeText(root.toString(), Charsets.UTF_8)
            if (!tmp.renameTo(f)) {
                tmp.copyTo(f, overwrite = true)
                tmp.delete()
            }
            true
        }.getOrElse {
            tmp.delete()
            false
        }
    }

    @Synchronized
    fun listMeta(context: Context): Map<String, UnlockVaultMeta> {
        val root = readRoot(context)
        val out = LinkedHashMap<String, UnlockVaultMeta>()
        val keys = root.keys()
        while (keys.hasNext()) {
            val id = keys.next()
            val entry = root.optJSONObject(id) ?: continue
            if (entry.optString("ct").isNotEmpty() && entry.optString("iv").isNotEmpty()) {
                out[id] = UnlockVaultMeta(
                    isPin = entry.optBoolean("isPin", true),
                    auto = entry.optBoolean("auto", true),
                )
            }
        }
        return out
    }

    @Synchronized
    fun save(
        context: Context,
        hostId: String,
        secret: String,
        isPin: Boolean,
        auto: Boolean,
    ): Boolean {
        if (hostId.isBlank() || secret.isEmpty()) return false
        val plain = secret.toByteArray(Charsets.UTF_8)
        if (plain.size > MAX_SECRET_BYTES) {
            plain.fill(0)
            return false
        }
        return try {
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.ENCRYPT_MODE, getOrCreateKey())
            val iv = cipher.iv
            val ct = cipher.doFinal(plain)
            val root = readRoot(context)
            root.put(
                hostId,
                JSONObject()
                    .put("isPin", isPin)
                    .put("auto", auto)
                    .put("iv", Base64.encodeToString(iv, Base64.NO_WRAP))
                    .put("ct", Base64.encodeToString(ct, Base64.NO_WRAP)),
            )
            writeRoot(context, root)
        } catch (_: Throwable) {
            false
        } finally {
            plain.fill(0)
        }
    }

    @Synchronized
    fun setAuto(context: Context, hostId: String, auto: Boolean): Boolean {
        val root = readRoot(context)
        val entry = root.optJSONObject(hostId) ?: return false
        entry.put("auto", auto)
        return writeRoot(context, root)
    }

    @Synchronized
    fun decrypt(context: Context, hostId: String): Pair<String, UnlockVaultMeta>? {
        val root = readRoot(context)
        val entry = root.optJSONObject(hostId) ?: return null
        val ivB64 = entry.optString("iv")
        val ctB64 = entry.optString("ct")
        if (ivB64.isEmpty() || ctB64.isEmpty()) return null
        return runCatching {
            val iv = Base64.decode(ivB64, Base64.NO_WRAP)
            val ct = Base64.decode(ctB64, Base64.NO_WRAP)
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(GCM_TAG_BITS, iv))
            val plain = cipher.doFinal(ct)
            val secret = String(plain, Charsets.UTF_8)
            plain.fill(0)
            secret to UnlockVaultMeta(
                isPin = entry.optBoolean("isPin", true),
                auto = entry.optBoolean("auto", true),
            )
        }.getOrNull()
    }

    @Synchronized
    fun remove(context: Context, hostId: String): Boolean {
        val root = readRoot(context)
        if (!root.has(hostId)) return true
        root.remove(hostId)
        return writeRoot(context, root)
    }
}
