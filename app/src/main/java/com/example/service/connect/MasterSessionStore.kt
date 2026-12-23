package com.example.service.connect

import android.content.Context
import android.content.SharedPreferences
import com.example.data.AndroidKeystoreSecretProtector
import com.example.data.SecretProtector

/**
 * How the phone reaches its paired Master. Derived from the address for legacy
 * prefs, or set explicitly by the connection coordinator.
 */
enum class MasterLinkKind {
    /** Master reached over an ADB tunnel at 127.0.0.1 / localhost. */
    USB_LOOPBACK,

    /** Master reached over Wi-Fi LAN (or USB tethering, which is still routed). */
    LAN,

    /** Master reached through a USB tethering interface (RNDIS/NCM). */
    USB_TETHER,
}

/** Persisted pairing identity for the Master this phone talks to. */
data class MasterSession(
    val masterHostPort: String,
    val linkKind: MasterLinkKind,
    val apiToken: String? = null,
    val pairedAtEpochMs: Long = 0L,
    val lastVerifiedEpochMs: Long = 0L,
    /** Per-device bearer for this worker's own `+2000` control listener. */
    val workerControlToken: String? = null,
) {
    val isUsbLoopback: Boolean
        get() = linkKind == MasterLinkKind.USB_LOOPBACK
}

/** Persisted connection preferences that are independent of a pairing. */
data class MasterPreferences(
    val sharePhoneEnabled: Boolean = false,
    val autoConnectOnOpen: Boolean = true,
)

/**
 * Single reader/writer for the pairing-related keys in `silica_worker_prefs`.
 *
 * The store intentionally reuses the legacy keys (`paired_master`,
 * `paired_api_token`, `usb_loopback_only`) as the canonical values so
 * [com.example.service.RpcService.loadPairedApiToken] and the legacy headless
 * paths keep working unchanged. New keys are additive only; [clearSession]
 * never touches LMK/OOM or tuning keys kept in the same preferences file.
 *
 * The cluster secret is NOT stored here: its single source of truth is the
 * DataStore config (`SilicaPreferencesRepository.CLUSTER_SECRET`).
 */
class MasterSessionStore(
    context: Context,
    private val secretProtector: SecretProtector = AndroidKeystoreSecretProtector(),
    private val clock: () -> Long = System::currentTimeMillis,
) {
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun loadSession(): MasterSession? {
        val host = prefs.getString(KEY_PAIRED_MASTER, null)
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
            ?: return null
        val token = prefs.getString(KEY_PAIRED_API_TOKEN, null)
            ?.takeIf { it.isNotEmpty() }
            ?.let { stored ->
                runCatching { secretProtector.unprotect(stored) }.getOrDefault("")
            }
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
        val workerControlToken = prefs.getString(KEY_WORKER_CONTROL_TOKEN, null)
            ?.takeIf { it.isNotEmpty() }
            ?.let { stored ->
                runCatching { secretProtector.unprotect(stored) }.getOrDefault("")
            }
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
        val explicitKind = prefs.getString(KEY_LINK_KIND, null)
            ?.let { raw -> MasterLinkKind.entries.firstOrNull { it.name == raw } }
        val linkKind = explicitKind ?: inferLegacyLinkKind(host)
        return MasterSession(
            masterHostPort = host,
            linkKind = linkKind,
            apiToken = token,
            pairedAtEpochMs = prefs.getLong(KEY_PAIRED_AT_MS, 0L),
            lastVerifiedEpochMs = prefs.getLong(KEY_LAST_VERIFIED_MS, 0L),
            workerControlToken = workerControlToken,
        )
    }

    fun saveSession(session: MasterSession) {
        val host = session.masterHostPort.trim()
        require(host.isNotEmpty()) { "Master host:port must not be blank" }
        val token = session.apiToken?.trim()?.takeIf { it.isNotEmpty() }
        val workerControlToken = session.workerControlToken?.trim()?.takeIf { it.isNotEmpty() }
        val existing = loadSession()
        val pairedAt = session.pairedAtEpochMs.takeIf { it > 0L }
            ?: existing?.takeIf { it.masterHostPort == host }?.pairedAtEpochMs
            ?: clock()
        val verifiedAt = session.lastVerifiedEpochMs.takeIf { it > 0L }
            ?: existing?.takeIf { it.masterHostPort == host }?.lastVerifiedEpochMs
            ?: 0L
        prefs.edit()
            // Legacy keys kept canonical for old readers. The API token is
            // encrypted at rest with the Keystore-backed protector.
            .putString(KEY_PAIRED_MASTER, host)
            .putString(KEY_PAIRED_API_TOKEN, token?.let { secretProtector.protect(it) } ?: "")
            .putString(
                KEY_WORKER_CONTROL_TOKEN,
                workerControlToken?.let { secretProtector.protect(it) } ?: ""
            )
            .putBoolean(KEY_USB_LOOPBACK_ONLY, session.linkKind == MasterLinkKind.USB_LOOPBACK)
            // Additive keys.
            .putString(KEY_LINK_KIND, session.linkKind.name)
            .putLong(KEY_PAIRED_AT_MS, pairedAt)
            .putLong(KEY_LAST_VERIFIED_MS, verifiedAt)
            .apply()
    }

    /** Records a successful health/handshake probe for the stored session. */
    fun markVerified(atEpochMs: Long = clock()) {
        if (loadSession() == null) return
        prefs.edit()
            .putLong(KEY_LAST_VERIFIED_MS, atEpochMs)
            .apply()
    }

    /**
     * Removes the pairing identity only. User preferences (`share_phone_enabled`,
     * `auto_connect_on_open`) and unrelated worker keys (LMK backoff, thermal
     * latches, etc.) are preserved.
     */
    fun clearSession() {
        prefs.edit()
            .remove(KEY_PAIRED_MASTER)
            .remove(KEY_PAIRED_API_TOKEN)
            .remove(KEY_WORKER_CONTROL_TOKEN)
            .remove(KEY_USB_LOOPBACK_ONLY)
            .remove(KEY_LINK_KIND)
            .remove(KEY_PAIRED_AT_MS)
            .remove(KEY_LAST_VERIFIED_MS)
            .apply()
    }

    fun loadPreferences(): MasterPreferences = MasterPreferences(
        sharePhoneEnabled = prefs.getBoolean(KEY_SHARE_PHONE, false),
        autoConnectOnOpen = prefs.getBoolean(KEY_AUTO_CONNECT, true),
    )

    fun setSharePhoneEnabled(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_SHARE_PHONE, enabled).apply()
    }

    fun setAutoConnectOnOpen(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_AUTO_CONNECT, enabled).apply()
    }

    companion object {
        const val PREFS_NAME = "silica_worker_prefs"

        // Legacy keys (read and written by RpcService today).
        const val KEY_PAIRED_MASTER = "paired_master"
        const val KEY_PAIRED_API_TOKEN = "paired_api_token"
        const val KEY_WORKER_CONTROL_TOKEN = "paired_worker_control_token"
        const val KEY_USB_LOOPBACK_ONLY = "usb_loopback_only"

        // Additive keys owned by this store.
        const val KEY_LINK_KIND = "master_link_kind"
        const val KEY_PAIRED_AT_MS = "master_paired_at_ms"
        const val KEY_LAST_VERIFIED_MS = "master_last_verified_ms"
        const val KEY_SHARE_PHONE = "share_phone_enabled"
        const val KEY_AUTO_CONNECT = "auto_connect_on_open"

        const val DEFAULT_CLUSTER_SECRET = "clusterd-default-hmac-key"

        /**
         * True only for a real, non-default HMAC secret. Non-loopback masters
         * reject registration signed with the default or a blank secret.
         */
        fun isUsableClusterSecret(secret: String?): Boolean {
            val trimmed = secret?.trim().orEmpty()
            return trimmed.isNotEmpty() && trimmed != DEFAULT_CLUSTER_SECRET
        }

        fun isLoopbackHostPort(hostPort: String): Boolean {
            val trimmed = hostPort.trim().lowercase()
            val host = when {
                trimmed.startsWith("[") -> trimmed.substringAfter("[").substringBefore("]")
                trimmed.count { it == ':' } > 1 -> trimmed
                else -> trimmed.substringBefore(":")
            }
            return host == "127.0.0.1" || host == "localhost" || host == "::1"
        }

        fun inferLegacyLinkKind(hostPort: String): MasterLinkKind =
            if (isLoopbackHostPort(hostPort)) MasterLinkKind.USB_LOOPBACK else MasterLinkKind.LAN
    }
}
