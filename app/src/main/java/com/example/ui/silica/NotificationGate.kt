package com.example.ui.silica

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat

/**
 * Runtime notification-permission flow for the Android 13+ foreground service.
 *
 * Preserves the legacy Command-screen semantics exactly: the first share-on after
 * install requests [Manifest.permission.POST_NOTIFICATIONS] and proceeds to
 * [onToggleEngine] regardless of the grant result — a denied permission only hides
 * the FGS notification, the worker still runs. Both the legacy Command screen and
 * the new shell's share toggle share this single implementation.
 */
@Composable
fun rememberEngineNotificationGate(onToggleEngine: (Boolean) -> Unit): (Boolean) -> Unit {
    val context = LocalContext.current
    val notifLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { _ ->
        onToggleEngine(true)
    }
    return { turnOn ->
        if (turnOn && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                notifLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            } else {
                onToggleEngine(true)
            }
        } else {
            onToggleEngine(turnOn)
        }
    }
}