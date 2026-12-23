package com.example.data

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Log
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Encrypts small persisted secrets (cluster HMAC secret, paired API token) at rest.
 *
 * Android's `androidx.security:security-crypto` EncryptedSharedPreferences is
 * deprecated, so this wraps a Keystore-backed AES-256-GCM key directly. Values
 * are stored as `enc:v1:<base64(ivLen || iv || ciphertext)>`; legacy plaintext
 * values are still readable so they can migrate on the next write.
 */
interface SecretProtector {
    fun protect(plaintext: String): String
    fun unprotect(stored: String): String

    companion object {
        const val PREFIX = "enc:v1:"
    }
}

class AndroidKeystoreSecretProtector : SecretProtector {

    override fun protect(plaintext: String): String {
        if (plaintext.isEmpty()) return ""
        if (plaintext.startsWith(SecretProtector.PREFIX)) return plaintext
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateKey())
        val ciphertext = cipher.doFinal(plaintext.toByteArray(Charsets.UTF_8))
        val iv = cipher.iv
        val combined = ByteArray(1 + iv.size + ciphertext.size)
        combined[0] = iv.size.toByte()
        System.arraycopy(iv, 0, combined, 1, iv.size)
        System.arraycopy(ciphertext, 0, combined, 1 + iv.size, ciphertext.size)
        return SecretProtector.PREFIX + Base64.encodeToString(combined, Base64.NO_WRAP)
    }

    override fun unprotect(stored: String): String {
        if (stored.isEmpty()) return ""
        // Legacy plaintext value from an older app version.
        if (!stored.startsWith(SecretProtector.PREFIX)) return stored
        return try {
            val combined = Base64.decode(stored.removePrefix(SecretProtector.PREFIX), Base64.NO_WRAP)
            if (combined.isEmpty()) return ""
            val ivLen = combined[0].toInt() and 0xff
            if (ivLen <= 0 || 1 + ivLen >= combined.size) return ""
            val iv = combined.copyOfRange(1, 1 + ivLen)
            val ciphertext = combined.copyOfRange(1 + ivLen, combined.size)
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(GCM_TAG_BITS, iv))
            String(cipher.doFinal(ciphertext), Charsets.UTF_8)
        } catch (e: Exception) {
            Log.w(TAG, "Failed to decrypt stored secret: ${e.javaClass.simpleName}")
            ""
        }
    }

    private fun getOrCreateKey(): SecretKey = synchronized(KEY_LOCK) {
        val keyStore = KeyStore.getInstance(KEYSTORE_PROVIDER).apply { load(null) }
        (keyStore.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE_PROVIDER)
        generator.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        generator.generateKey()
    }

    companion object {
        private val KEY_LOCK = Any()
        private const val TAG = "SilicaSecret"
        private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
        private const val KEY_ALIAS = "silica_cluster_secret_key_v1"
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
        private const val GCM_TAG_BITS = 128
    }
}
