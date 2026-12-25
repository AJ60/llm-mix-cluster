package com.example.service.rpc

import com.example.BuildConfig

/**
 * Optional JNI bridge to `libsilica_worker_jni.so` (`crates/silica-android-jni`),
 * backed by the shared Rust `silica-protocol` and `silica-policy` crates.
 *
 * Gracefully falls back to Kotlin implementations on JVM unit tests (Robolectric)
 * or when `-PsilicaRustWorkerJni=false` is passed at build time.
 */
object RustWorkerBridge {
    private const val EXPECTED_ABI_VERSION = 1

    val isAvailable: Boolean by lazy {
        if (!BuildConfig.SILICA_RUST_WORKER_JNI) {
            return@lazy false
        }
        try {
            System.loadLibrary("silica_worker_jni")
            nativeAbiVersion() == EXPECTED_ABI_VERSION
        } catch (_: UnsatisfiedLinkError) {
            false
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    private external fun nativeAbiVersion(): Int

    @JvmStatic
    private external fun nativeClampSafeRamPercent(percent: Int): Int

    @JvmStatic
    private external fun nativeAndroidSafeRamCapMb(
        totalRamMb: Double,
        availableRamMb: Double,
        safeRamPercent: Int,
    ): Double

    @JvmStatic
    private external fun nativeDecodeV11Request(secret: String, frame: ByteArray): ByteArray?

    @JvmStatic
    private external fun nativeBuildV11Reply(
        secret: String,
        nonce: ByteArray,
        capMb: Int,
        cores: Int,
        flags: Int,
        status: Int,
    ): ByteArray?

    @JvmStatic
    private external fun nativeIsBearerAuthorized(
        authHeader: String?,
        expectedToken: String?,
        isLoopbackPeer: Boolean,
        requireAuth: Boolean,
    ): Boolean

    fun clampSafeRamPercent(percent: Int): Int? =
        if (isAvailable) nativeClampSafeRamPercent(percent) else null

    fun androidSafeRamCapMb(
        totalRamMb: Double,
        availableRamMb: Double,
        safeRamPercent: Int,
    ): Double? =
        if (isAvailable) nativeAndroidSafeRamCapMb(totalRamMb, availableRamMb, safeRamPercent) else null

    fun decodeV11Request(secret: String, frame: ByteArray): ByteArray? {
        if (!isAvailable) return null
        val nonce = nativeDecodeV11Request(secret, frame) ?: return null
        return if (nonce.size == 8) nonce else null
    }

    fun buildV11Reply(
        secret: String,
        nonce: ByteArray,
        capMb: Int,
        cores: Int,
        flags: Int,
        status: Int,
    ): ByteArray? {
        if (!isAvailable || nonce.size != 8) return null
        val reply = nativeBuildV11Reply(secret, nonce, capMb, cores, flags, status) ?: return null
        return if (reply.size == 32) reply else null
    }

    fun isBearerAuthorized(
        authHeader: String?,
        expectedToken: String?,
        isLoopbackPeer: Boolean,
        requireAuth: Boolean,
    ): Boolean? =
        if (isAvailable) {
            nativeIsBearerAuthorized(authHeader, expectedToken, isLoopbackPeer, requireAuth)
        } else {
            null
        }
}
