package com.example.service

import android.app.Activity
import android.content.Intent
import android.os.Bundle

class RpcControlActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Forward the launch extras that `adb shell am start` passes to this
        // activity. The previous implementation shadowed the Activity `intent`
        // with the service intent, so `extra_rpc_port` was always 0 and native
        // RPC was always disabled.
        val incoming = intent
        val qrUri = incoming.getStringExtra(RpcService.EXTRA_QR_URI)?.takeIf { it.isNotBlank() }
        val serviceIntent = Intent(this, RpcService::class.java).apply {
            action = if (qrUri != null) RpcService.ACTION_PAIR_QR_URI else RpcService.ACTION_AUTO_DETECT_MASTER
            if (qrUri != null) {
                putExtra(RpcService.EXTRA_QR_URI, qrUri)
            }
            putExtra(
                RpcService.EXTRA_CLUSTER_SECRET,
                incoming.getStringExtra(RpcService.EXTRA_CLUSTER_SECRET)
                    ?: "clusterd-default-hmac-key"
            )
            putExtra(
                RpcService.EXTRA_FORCE_EMBEDDED_RPC,
                !incoming.getBooleanExtra(RpcService.EXTRA_NATIVE_RPC, false)
            )
            putExtra(
                RpcService.EXTRA_RPC_PORT,
                incoming.getIntExtra(RpcService.EXTRA_RPC_PORT, 0)
            )
        }
        startForegroundService(serviceIntent)
        finish()
    }
}
