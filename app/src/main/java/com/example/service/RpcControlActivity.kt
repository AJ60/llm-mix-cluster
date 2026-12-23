package com.example.service

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Process
import android.util.Log

class RpcControlActivity : Activity() {
    companion object {
        private const val TAG = "RpcControlActivity"
        private const val MAX_QR_URI_LENGTH = 2048
        private const val MAX_SECRET_LENGTH = 256
        private val TRUSTED_EXTERNAL_CALLERS = setOf("com.android.shell", "android")

        internal fun isTrustedLauncher(
            launchedUid: Int?,
            launchedPkg: String?,
            selfUid: Int,
            selfPkg: String
        ): Boolean {
            if (launchedUid != null) {
                return launchedUid == selfUid ||
                    launchedUid == Process.SHELL_UID ||
                    launchedUid == Process.SYSTEM_UID
            }
            if (launchedPkg.isNullOrBlank()) return false
            return launchedPkg == selfPkg || launchedPkg in TRUSTED_EXTERNAL_CALLERS
        }

        internal fun isTrustedCallerPackage(callerPkg: String?, selfPkg: String): Boolean {
            return isTrustedLauncher(null, callerPkg, -1, selfPkg)
        }

        internal fun isValidRpcPort(port: Int): Boolean {
            // Leave headroom for ggml-RPC (+1000) and HTTP control (+2000) ports.
            return port == 0 || port in 1024..63535
        }

        internal fun isValidQrUri(raw: String): Boolean {
            if (raw.length > MAX_QR_URI_LENGTH) return false
            if (raw.any { it.code < 0x20 || it.code == 0x7F }) return false
            val scheme = Uri.parse(raw).scheme?.lowercase()
            return scheme == "silica" || scheme == "clusterd"
        }

        internal fun isValidClusterSecret(raw: String): Boolean {
            if (raw.isBlank() || raw.length > MAX_SECRET_LENGTH) return false
            return raw.all { it.code in 0x20..0x7E }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        // Block third-party apps from spoofing worker configuration while keeping
        // in-app launches and `adb shell am start` headless automation working.
        val launchedUid = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            runCatching { launchedFromUid }.getOrNull()?.takeIf { it >= 0 }
        } else {
            null
        }
        val androidAppReferrerHost = referrer
            ?.takeIf { it.scheme.equals("android-app", ignoreCase = true) }
            ?.host
        val launchedPkg = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            runCatching { launchedFromPackage }.getOrNull() ?: callingPackage ?: androidAppReferrerHost
        } else {
            callingPackage ?: androidAppReferrerHost
        }
        if (!isTrustedLauncher(launchedUid, launchedPkg, Process.myUid(), packageName)) {
            Log.w(TAG, "Rejected untrusted RpcControlActivity caller: uid=$launchedUid pkg=$launchedPkg")
            finish()
            return
        }

        val incoming = intent ?: run {
            finish()
            return
        }

        val rpcPort = incoming.getIntExtra(RpcService.EXTRA_RPC_PORT, 0)
        if (!isValidRpcPort(rpcPort)) {
            Log.w(TAG, "Rejected invalid extra_rpc_port=$rpcPort (expected 0 or 1024..65535)")
            finish()
            return
        }

        val rawQrUri = incoming.getStringExtra(RpcService.EXTRA_QR_URI)?.takeIf { it.isNotBlank() }
        if (rawQrUri != null && !isValidQrUri(rawQrUri)) {
            Log.w(TAG, "Rejected invalid extra_qr_uri (must be clusterd:// or silica:// URI <= $MAX_QR_URI_LENGTH chars)")
            finish()
            return
        }

        val rawHmacKey = incoming.getStringExtra(RpcService.EXTRA_HMAC_KEY)?.takeIf { it.isNotBlank() }
        if (rawHmacKey != null && !isValidClusterSecret(rawHmacKey)) {
            Log.w(TAG, "Rejected invalid extra_hmac_key format/length")
            finish()
            return
        }

        val rawSecret = incoming.getStringExtra(RpcService.EXTRA_CLUSTER_SECRET)?.takeIf { it.isNotBlank() }
        if (rawSecret != null && !isValidClusterSecret(rawSecret)) {
            Log.w(TAG, "Rejected invalid extra_cluster_secret format/length")
            finish()
            return
        }
        val effectiveSecret = rawHmacKey ?: rawSecret

        val rawApiToken = incoming.getStringExtra(RpcService.EXTRA_API_TOKEN)?.takeIf { it.isNotBlank() }
        if (rawApiToken != null && !isValidClusterSecret(rawApiToken)) {
            Log.w(TAG, "Rejected invalid extra_api_token format/length")
            finish()
            return
        }

        val rawWorkerControlToken = incoming.getStringExtra(RpcService.EXTRA_WORKER_CONTROL_TOKEN)
            ?.takeIf { it.isNotBlank() }
        if (rawWorkerControlToken != null && !isValidClusterSecret(rawWorkerControlToken)) {
            Log.w(TAG, "Rejected invalid extra_worker_control_token format/length")
            finish()
            return
        }

        val serviceIntent = Intent(this, RpcService::class.java).apply {
            action = if (rawQrUri != null) RpcService.ACTION_PAIR_QR_URI else RpcService.ACTION_AUTO_DETECT_MASTER
            if (rawQrUri != null) {
                putExtra(RpcService.EXTRA_QR_URI, rawQrUri)
            }
            if (effectiveSecret != null) {
                putExtra(RpcService.EXTRA_CLUSTER_SECRET, effectiveSecret)
            }
            if (rawApiToken != null) {
                putExtra(RpcService.EXTRA_API_TOKEN, rawApiToken)
            }
            if (rawWorkerControlToken != null) {
                putExtra(RpcService.EXTRA_WORKER_CONTROL_TOKEN, rawWorkerControlToken)
            }
            if (incoming.hasExtra(RpcService.EXTRA_USB_ONLY)) {
                putExtra(
                    RpcService.EXTRA_USB_ONLY,
                    incoming.getBooleanExtra(RpcService.EXTRA_USB_ONLY, true)
                )
            }
            putExtra(
                RpcService.EXTRA_FORCE_EMBEDDED_RPC,
                !incoming.getBooleanExtra(RpcService.EXTRA_NATIVE_RPC, false)
            )
            putExtra(RpcService.EXTRA_RPC_PORT, rpcPort)
            putExtra(RpcService.EXTRA_HEADLESS, true)
        }
        startForegroundService(serviceIntent)
        finish()
    }
}
